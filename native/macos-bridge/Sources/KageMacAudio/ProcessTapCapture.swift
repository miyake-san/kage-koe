// Captura de áudio do sistema no macOS 14.2+ via Core Audio Process Tap
// (`AudioHardwareCreateProcessTap` / `CATapDescription`) + microfone independente (`AVAudioEngine`).
// Evita o indicador de gravação de tela do ScreenCaptureKit e captura daemons sem janela
// (`callservicesd`). Contrato: docs/rfcs/01-audio-stealth.md §3.1 e §3.5.4.A (ADR-0002).
//
// Regras de tempo real: o IOProc do sistema é uma função `@convention(c)` que lê apenas memória
// crua (`RTContext`), sem ARC, sem locks e sem alocação.

import AudioToolbox
import AVFoundation
import CoreAudio
import Foundation
import KageMacFFI

// MARK: - Contexto RT (memória crua, sem ARC)

/// Lido pelo IOProc no thread RT. Só é modificado com o IOProc parado.
struct RTContext {
    var pcmCallback: KageAudioPcmCallback?
    var userData: UnsafeMutableRawPointer?
    var sampleRateHz: UInt32
    /// Buffer pré-alocado para intercalar áudio não-intercalado sem alocar no thread RT.
    var scratch: UnsafeMutablePointer<Float>
    var scratchCapacity: Int
    /// Frames entregues (atômico relaxed): lido pelo watchdog de vida na fila de controle.
    var frameCounter: UnsafeMutablePointer<UInt64>
}

private let scratchCapacitySamples = 16_384 * 8

private func status(_ s: KageAudioStatus) -> Int32 { Int32(s.rawValue) }
private func channel(_ c: KageMacChannel) -> UInt32 { UInt32(c.rawValue) }
private func eventKind(_ e: KageMacAudioEventKind) -> UInt32 { UInt32(e.rawValue) }

/// IOProc do Aggregate Device do tap. Executa no thread *time-constraint* do Core Audio.
private let systemAudioIOProc: AudioDeviceIOProc = { _, _, inInputData, inInputTime, _, _, clientData in
    guard let clientData else { return noErr }
    let ctx = clientData.assumingMemoryBound(to: RTContext.self)
    guard let callback = ctx.pointee.pcmCallback else { return noErr }

    let buffers = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: inInputData))
    guard buffers.count > 0, let first = buffers[0].mData else { return noErr }
    let hostNs = AudioConvertHostTimeToNanos(inInputTime.pointee.mHostTime)

    if buffers.count == 1 {
        // Caso comum: Float32 intercalado em um único buffer.
        let channels = max(buffers[0].mNumberChannels, 1)
        let frames = buffers[0].mDataByteSize / (UInt32(MemoryLayout<Float>.size) * channels)
        kage_ffi_counter_add(ctx.pointee.frameCounter, UInt64(frames))
        callback(ctx.pointee.userData, channel(KAGE_CHANNEL_SYSTEM_AUDIO), ctx.pointee.sampleRateHz,
                 UInt16(channels), frames, first.assumingMemoryBound(to: Float.self), hostNs)
        return noErr
    }

    // Não-intercalado: um canal por buffer → intercala no scratch pré-alocado.
    let channelCount = buffers.count
    let frames = Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size
    guard frames * channelCount <= ctx.pointee.scratchCapacity else { return noErr } // descarta (backpressure)
    let out = ctx.pointee.scratch
    for c in 0..<channelCount {
        guard let src = buffers[c].mData?.assumingMemoryBound(to: Float.self) else { continue }
        for f in 0..<frames {
            out[f * channelCount + c] = src[f]
        }
    }
    kage_ffi_counter_add(ctx.pointee.frameCounter, UInt64(frames))
    callback(ctx.pointee.userData, channel(KAGE_CHANNEL_SYSTEM_AUDIO), ctx.pointee.sampleRateHz,
             UInt16(channelCount), UInt32(frames), UnsafePointer(out), hostNs)
    return noErr
}

/// Um stream sem frames por mais que isso é considerado parado e é reconstruído.
private let stallThresholdMs: UInt32 = 1_500
private let watchdogIntervalMs = 500
/// Intervalo mínimo entre reinícios do mesmo stream (evita loop de reconstrução).
private let minRestartIntervalSec: TimeInterval = 3

// MARK: - Helpers HAL

private func address(_ selector: AudioObjectPropertySelector,
                     _ scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal) -> AudioObjectPropertyAddress
{
    AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
}

private func processObject(for pid: pid_t) -> AudioObjectID? {
    var addr = address(kAudioHardwarePropertyTranslatePIDToProcessObject)
    var pidValue = pid
    var object = AudioObjectID(kAudioObjectUnknown)
    var size = UInt32(MemoryLayout<AudioObjectID>.size)
    let err = AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr,
                                         UInt32(MemoryLayout<pid_t>.size), &pidValue, &size, &object)
    return err == noErr && object != kAudioObjectUnknown ? object : nil
}

private func defaultOutputDevice() -> AudioObjectID? {
    var addr = address(kAudioHardwarePropertyDefaultOutputDevice)
    var device = AudioObjectID(kAudioObjectUnknown)
    var size = UInt32(MemoryLayout<AudioObjectID>.size)
    let err = AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &device)
    return err == noErr && device != kAudioObjectUnknown ? device : nil
}

private func stringProperty(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> String? {
    var addr = address(selector)
    var value: Unmanaged<CFString>?
    var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
    let err = withUnsafeMutablePointer(to: &value) { ptr in
        AudioObjectGetPropertyData(object, &addr, 0, nil, &size, ptr)
    }
    guard err == noErr, let value else { return nil }
    return value.takeRetainedValue() as String
}

private func tapFormat(_ tapID: AudioObjectID) -> AudioStreamBasicDescription? {
    var addr = address(kAudioTapPropertyFormat)
    var asbd = AudioStreamBasicDescription()
    var size = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
    let err = AudioObjectGetPropertyData(tapID, &addr, 0, nil, &size, &asbd)
    return err == noErr ? asbd : nil
}

// MARK: - Sessão de captura

@available(macOS 14.2, *)
final class TapSession {
    private let captureSystem: Bool
    private let captureMic: Bool
    private let excludeSelf: Bool
    private let targetPIDs: [pid_t]
    private let micSelection: KageMicSelection
    private let micDeviceUID: String?
    private let pcmCallback: KageAudioPcmCallback?
    private let eventCallback: KageAudioEventCallback?
    private let userData: UnsafeMutableRawPointer?

    /// Fila serial de controle: todas as mutações de estado acontecem aqui.
    private let control = DispatchQueue(label: "dev.miyake.kagekoe.audio.ctrl")

    private var tapID = AudioObjectID(kAudioObjectUnknown)
    private var tapUUID = UUID()
    private var aggregateID = AudioObjectID(kAudioObjectUnknown)
    private var ioProcID: AudioDeviceIOProcID?
    private let rtContext: UnsafeMutablePointer<RTContext>

    private var micEngine: AVAudioEngine?
    private let micScratch: UnsafeMutablePointer<Float>
    private let micFrameCounter: UnsafeMutablePointer<UInt64>
    private var micConfigObserver: NSObjectProtocol?
    private var outputListener: AudioObjectPropertyListenerBlock?
    private var pidSources: [DispatchSourceProcess] = []
    private var running = false

    // Watchdog de vida dos streams (fila de controle).
    private var watchdog: DispatchSourceTimer?
    private var lastSystemFrames: UInt64 = 0
    private var lastMicFrames: UInt64 = 0
    private var systemStallMs: UInt32 = 0
    private var micStallMs: UInt32 = 0
    private var lastSystemRestart = Date.distantPast
    private var lastMicRestart = Date.distantPast

    init(config: KageTapStartConfig,
         pcmCallback: KageAudioPcmCallback?,
         eventCallback: KageAudioEventCallback?,
         userData: UnsafeMutableRawPointer?)
    {
        captureSystem = config.capture_system_audio
        captureMic = config.capture_microphone
        excludeSelf = config.exclude_self_pid
        if let pids = config.target_pids, config.target_pids_len > 0 {
            targetPIDs = UnsafeBufferPointer(start: pids, count: config.target_pids_len).map { pid_t(bitPattern: $0) }
        } else {
            targetPIDs = []
        }
        micSelection = KageMicSelection(rawValue: config.mic_selection)
        micDeviceUID = config.mic_device_uid.map { String(cString: $0) }
        self.pcmCallback = pcmCallback
        self.eventCallback = eventCallback
        self.userData = userData

        let scratch = UnsafeMutablePointer<Float>.allocate(capacity: scratchCapacitySamples)
        scratch.initialize(repeating: 0, count: scratchCapacitySamples)
        let systemCounter = UnsafeMutablePointer<UInt64>.allocate(capacity: 1)
        systemCounter.initialize(to: 0)
        rtContext = UnsafeMutablePointer<RTContext>.allocate(capacity: 1)
        rtContext.initialize(to: RTContext(pcmCallback: pcmCallback, userData: userData, sampleRateHz: 48_000,
                                           scratch: scratch, scratchCapacity: scratchCapacitySamples,
                                           frameCounter: systemCounter))
        micScratch = UnsafeMutablePointer<Float>.allocate(capacity: scratchCapacitySamples)
        micScratch.initialize(repeating: 0, count: scratchCapacitySamples)
        micFrameCounter = UnsafeMutablePointer<UInt64>.allocate(capacity: 1)
        micFrameCounter.initialize(to: 0)
    }

    deinit {
        rtContext.pointee.scratch.deallocate()
        rtContext.pointee.frameCounter.deallocate()
        rtContext.deinitialize(count: 1)
        rtContext.deallocate()
        micScratch.deallocate()
        micFrameCounter.deallocate()
    }

    // MARK: Ciclo de vida público (chamado do Rust, serializado na fila de controle)

    func create() -> Int32 {
        control.sync {
            guard captureSystem else { return status(KAGE_AUDIO_OK) }
            let tapStatus = createTap()
            guard tapStatus == status(KAGE_AUDIO_OK) else { return tapStatus }
            let aggStatus = createAggregate()
            if aggStatus != status(KAGE_AUDIO_OK) { destroyTap() }
            return aggStatus
        }
    }

    func start() -> Int32 {
        control.sync {
            guard !running else { return status(KAGE_AUDIO_OK) }
            if captureMic, AVCaptureDevice.authorizationStatus(for: .audio) == .denied
                || AVCaptureDevice.authorizationStatus(for: .audio) == .restricted
            {
                return status(KAGE_AUDIO_ERR_TCC_DENIED)
            }
            if captureSystem {
                let s = startSystemIO()
                guard s == status(KAGE_AUDIO_OK) else { return s }
                installOutputListener()
                watchTargetPIDs()
            }
            if captureMic {
                let s = startMic()
                if s != status(KAGE_AUDIO_OK) {
                    stopAllLocked()
                    return s
                }
            }
            running = true
            startWatchdog()
            return status(KAGE_AUDIO_OK)
        }
    }

    func stop() -> Int32 {
        control.sync {
            stopAllLocked()
            return status(KAGE_AUDIO_OK)
        }
    }

    func destroy() {
        control.sync {
            stopAllLocked()
            destroyAggregate()
            destroyTap()
        }
    }

    // MARK: Tap + Aggregate Device

    private func createTap() -> Int32 {
        let description: CATapDescription
        let processObjects = targetPIDs.compactMap(processObject(for:))
        if !targetPIDs.isEmpty {
            guard !processObjects.isEmpty else { return status(KAGE_AUDIO_ERR_INVALID_ARG) }
            description = CATapDescription(stereoMixdownOfProcesses: processObjects)
            description.isExclusive = false
        } else {
            // O próprio processo só tem objeto de áudio depois de produzir som; sem ele, tap global puro.
            let excluded = excludeSelf ? [processObject(for: getpid())].compactMap { $0 } : []
            description = CATapDescription(stereoGlobalTapButExcludeProcesses: excluded)
            description.isExclusive = true
        }
        tapUUID = UUID()
        description.uuid = tapUUID
        description.name = "KageKoe-Tap-\(tapUUID.uuidString)"
        description.muteBehavior = .unmuted // o usuário continua ouvindo a reunião
        description.isPrivate = true

        var newTap = AudioObjectID(kAudioObjectUnknown)
        guard AudioHardwareCreateProcessTap(description, &newTap) == noErr, newTap != kAudioObjectUnknown else {
            return status(KAGE_AUDIO_ERR_TAP_CREATE_FAILED)
        }
        tapID = newTap
        return status(KAGE_AUDIO_OK)
    }

    private func createAggregate() -> Int32 {
        guard let output = defaultOutputDevice(),
              let outputUID = stringProperty(output, kAudioDevicePropertyDeviceUID)
        else { return status(KAGE_AUDIO_ERR_AGGREGATE_FAILED) }

        let aggUUID = UUID().uuidString
        // O output padrão ancora o clock: um aggregate só com sub-tap pode parar de receber callbacks.
        let description: [String: Any] = [
            kAudioAggregateDeviceNameKey: "KageKoeAgg-\(aggUUID)",
            kAudioAggregateDeviceUIDKey: "dev.miyake.kagekoe.agg.\(aggUUID)",
            kAudioAggregateDeviceMainSubDeviceKey: outputUID,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: outputUID]],
            kAudioAggregateDeviceTapListKey: [[
                kAudioSubTapUIDKey: tapUUID.uuidString,
                kAudioSubTapDriftCompensationKey: true,
            ]],
        ]
        var newAggregate = AudioObjectID(kAudioObjectUnknown)
        guard AudioHardwareCreateAggregateDevice(description as CFDictionary, &newAggregate) == noErr,
              newAggregate != kAudioObjectUnknown
        else { return status(KAGE_AUDIO_ERR_AGGREGATE_FAILED) }
        aggregateID = newAggregate

        if let format = tapFormat(tapID), format.mSampleRate > 0 {
            rtContext.pointee.sampleRateHz = UInt32(format.mSampleRate.rounded())
        }
        return status(KAGE_AUDIO_OK)
    }

    private func startSystemIO() -> Int32 {
        guard aggregateID != kAudioObjectUnknown else { return status(KAGE_AUDIO_ERR_AGGREGATE_FAILED) }
        var procID: AudioDeviceIOProcID?
        guard AudioDeviceCreateIOProcID(aggregateID, systemAudioIOProc, rtContext, &procID) == noErr,
              let procID
        else { return status(KAGE_AUDIO_ERR_IOPROC_FAILED) }
        guard AudioDeviceStart(aggregateID, procID) == noErr else {
            AudioDeviceDestroyIOProcID(aggregateID, procID)
            return status(KAGE_AUDIO_ERR_IOPROC_FAILED)
        }
        ioProcID = procID
        return status(KAGE_AUDIO_OK)
    }

    private func stopSystemIO() {
        guard let procID = ioProcID else { return }
        AudioDeviceStop(aggregateID, procID)
        // Bloqueia até o último callback em voo terminar: depois disso o RTContext pode mudar.
        AudioDeviceDestroyIOProcID(aggregateID, procID)
        ioProcID = nil
    }

    private func destroyAggregate() {
        guard aggregateID != kAudioObjectUnknown else { return }
        AudioHardwareDestroyAggregateDevice(aggregateID)
        aggregateID = AudioObjectID(kAudioObjectUnknown)
    }

    private func destroyTap() {
        guard tapID != kAudioObjectUnknown else { return }
        AudioHardwareDestroyProcessTap(tapID)
        tapID = AudioObjectID(kAudioObjectUnknown)
    }

    private func stopAllLocked() {
        watchdog?.cancel()
        watchdog = nil
        removeOutputListener()
        pidSources.forEach { $0.cancel() }
        pidSources.removeAll()
        stopMic()
        stopSystemIO()
        running = false
    }

    // MARK: Watchdog de vida: reconstrói streams que pararam de entregar frames

    private func startWatchdog() {
        lastSystemFrames = kage_ffi_counter_load(rtContext.pointee.frameCounter)
        lastMicFrames = kage_ffi_counter_load(micFrameCounter)
        systemStallMs = 0
        micStallMs = 0
        let timer = DispatchSource.makeTimerSource(queue: control)
        timer.schedule(deadline: .now() + .milliseconds(watchdogIntervalMs),
                       repeating: .milliseconds(watchdogIntervalMs))
        timer.setEventHandler { [weak self] in self?.checkStreamLiveness() }
        timer.resume()
        watchdog = timer
    }

    private func checkStreamLiveness() {
        guard running else { return }
        let step = UInt32(watchdogIntervalMs)
        if captureSystem {
            let frames = kage_ffi_counter_load(rtContext.pointee.frameCounter)
            systemStallMs = frames == lastSystemFrames ? systemStallMs + step : 0
            lastSystemFrames = frames
            if systemStallMs >= stallThresholdMs, Date().timeIntervalSince(lastSystemRestart) >= minRestartIntervalSec {
                restartSystem(stalledMs: systemStallMs, reason: "áudio do sistema sem frames")
            }
        }
        if captureMic {
            let frames = kage_ffi_counter_load(micFrameCounter)
            micStallMs = frames == lastMicFrames ? micStallMs + step : 0
            lastMicFrames = frames
            if micStallMs >= stallThresholdMs, Date().timeIntervalSince(lastMicRestart) >= minRestartIntervalSec {
                restartMic(stalledMs: micStallMs, reason: "microfone sem frames")
            }
        }
    }

    /// Fila de controle. Mantém o tap; recria o Aggregate Device + IOProc.
    private func restartSystem(stalledMs: UInt32, reason: String) {
        lastSystemRestart = Date()
        systemStallMs = 0
        stopSystemIO()
        destroyAggregate()
        if createAggregate() == status(KAGE_AUDIO_OK), startSystemIO() == status(KAGE_AUDIO_OK) {
            emit(KAGE_EVENT_STREAM_RESTARTED, KAGE_CHANNEL_SYSTEM_AUDIO, stalledMs, reason)
        } else {
            emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_SYSTEM_AUDIO, stalledMs, "\(reason); reconstrução falhou")
        }
    }

    /// Fila de controle. Recria o AVAudioEngine do microfone (o formato pode ter mudado).
    private func restartMic(stalledMs: UInt32, reason: String) {
        lastMicRestart = Date()
        micStallMs = 0
        stopMic()
        if startMic() == status(KAGE_AUDIO_OK) {
            emit(KAGE_EVENT_STREAM_RESTARTED, KAGE_CHANNEL_LOCAL_MIC, stalledMs, reason)
        } else {
            emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_LOCAL_MIC, stalledMs, "\(reason); reinício falhou")
        }
    }

    private func stopMic() {
        if let observer = micConfigObserver {
            NotificationCenter.default.removeObserver(observer)
            micConfigObserver = nil
        }
        if let engine = micEngine {
            engine.inputNode.removeTap(onBus: 0)
            engine.stop()
            micEngine = nil
        }
    }

    // MARK: Troca de dispositivo de saída (AirPods ↔ alto-falantes) — fora do thread RT

    private func installOutputListener() {
        guard outputListener == nil else { return }
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            self?.rebuildAggregateForNewOutput()
        }
        var addr = address(kAudioHardwarePropertyDefaultOutputDevice)
        if AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &addr, control, block) == noErr {
            outputListener = block
        }
    }

    private func removeOutputListener() {
        guard let block = outputListener else { return }
        var addr = address(kAudioHardwarePropertyDefaultOutputDevice)
        AudioObjectRemovePropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &addr, control, block)
        outputListener = nil
    }

    /// Executa na fila de controle (o listener foi registrado nela).
    private func rebuildAggregateForNewOutput() {
        guard running, captureSystem else { return }
        stopSystemIO()
        destroyAggregate()
        guard createAggregate() == status(KAGE_AUDIO_OK), startSystemIO() == status(KAGE_AUDIO_OK) else {
            emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_SYSTEM_AUDIO, 0, "falha ao reconstruir aggregate")
            return
        }
        let name = defaultOutputDevice().flatMap { stringProperty($0, kAudioObjectPropertyName) } ?? "desconhecido"
        emit(KAGE_EVENT_DEVICE_SWITCHED, KAGE_CHANNEL_SYSTEM_AUDIO, rtContext.pointee.sampleRateHz, name)
    }

    private func watchTargetPIDs() {
        for pid in targetPIDs {
            let source = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: control)
            source.setEventHandler { [weak self] in
                self?.emit(KAGE_EVENT_TARGET_PID_EXITED, KAGE_CHANNEL_SYSTEM_AUDIO, UInt32(bitPattern: pid), nil)
            }
            source.resume()
            pidSources.append(source)
        }
    }

    // MARK: Microfone independente (preserva A2DP; ver RFC 01 §3.1.2)

    private func startMic() -> Int32 {
        guard let device = resolveMicDevice(selection: micSelection, uid: micDeviceUID) else {
            emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_LOCAL_MIC, 0,
                 "microfone não encontrado (seleção \(micSelection.rawValue), uid \(micDeviceUID ?? "-"))")
            return status(KAGE_AUDIO_ERR_INVALID_ARG)
        }
        let engine = AVAudioEngine()
        let input = engine.inputNode
        // Fixa o dispositivo ANTES de ler o formato/preparar o engine: sem isso o AVAudioEngine
        // segue o padrão do sistema (ex.: o mic HFP do fone Bluetooth).
        if let unit = input.audioUnit {
            var deviceID = device.id
            let err = AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0,
                                           &deviceID, UInt32(MemoryLayout<AudioObjectID>.size))
            if err != noErr {
                emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_LOCAL_MIC, UInt32(bitPattern: err),
                     "não foi possível selecionar \(device.name)")
                return status(KAGE_AUDIO_ERR_IOPROC_FAILED)
            }
        }
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            return status(KAGE_AUDIO_ERR_INVALID_ARG)
        }
        let channels = Int(format.channelCount)
        let sampleRate = UInt32(format.sampleRate.rounded())
        let interleaved = format.isInterleaved
        let callback = pcmCallback
        let userData = userData
        let scratch = micScratch
        let counter = micFrameCounter
        let maxFrames = scratchCapacitySamples / channels

        input.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, time in
            guard let callback, let data = buffer.floatChannelData else { return }
            let hostNs = AudioConvertHostTimeToNanos(time.hostTime)
            let total = Int(buffer.frameLength)
            kage_ffi_counter_add(counter, UInt64(total))
            if interleaved || channels == 1 {
                callback(userData, channel(KAGE_CHANNEL_LOCAL_MIC), sampleRate, UInt16(channels),
                         UInt32(total), UnsafePointer(data[0]), hostNs)
                return
            }
            var offset = 0
            while offset < total {
                let frames = min(maxFrames, total - offset)
                for c in 0..<channels {
                    let src = data[c] + offset
                    for f in 0..<frames {
                        scratch[f * channels + c] = src[f]
                    }
                }
                callback(userData, channel(KAGE_CHANNEL_LOCAL_MIC), sampleRate, UInt16(channels),
                         UInt32(frames), UnsafePointer(scratch), hostNs)
                offset += frames
            }
        }
        do {
            engine.prepare()
            try engine.start()
        } catch {
            input.removeTap(onBus: 0)
            emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_LOCAL_MIC, 0,
                 "AVAudioEngine.start falhou: \(error.localizedDescription)")
            return status(KAGE_AUDIO_ERR_IOPROC_FAILED)
        }
        micEngine = engine
        // Informa qual microfone está sendo gravado (diagnóstico e UI).
        emit(KAGE_EVENT_DEVICE_SWITCHED, KAGE_CHANNEL_LOCAL_MIC, sampleRate, device.name)
        // O AVAudioEngine para sozinho quando o hardware muda de configuração (ex.: o Aggregate
        // Device do tap sendo criado/iniciado, troca de mic). Sem isso, o mic fica mudo em silêncio.
        micConfigObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.control.async {
                guard self.running, self.micEngine === engine else { return }
                self.restartMic(stalledMs: 0, reason: "configuração do AVAudioEngine mudou")
            }
        }
        return status(KAGE_AUDIO_OK)
    }

    // MARK: Eventos

    private func emit(_ kind: KageMacAudioEventKind, _ source: KageMacChannel, _ value: UInt32, _ detail: String?) {
        guard let eventCallback else { return }
        if let detail {
            detail.withCString { eventCallback(userData, eventKind(kind), channel(source), value, $0) }
        } else {
            eventCallback(userData, eventKind(kind), channel(source), value, nil)
        }
    }
}

// MARK: - Exportações C-ABI (`include/kage_mac_audio.h`)

@_cdecl("kage_audio_is_process_tap_supported")
public func kageAudioIsProcessTapSupported() -> Bool {
    if #available(macOS 14.2, *) { return true }
    return false
}

@_cdecl("kage_audio_check_mic_tcc_status")
public func kageAudioCheckMicTccStatus() -> Int32 {
    Int32(AVCaptureDevice.authorizationStatus(for: .audio).rawValue)
}

@_cdecl("kage_audio_tap_create")
public func kageAudioTapCreate(_ config: UnsafePointer<KageTapStartConfig>?,
                               _ pcmCallback: KageAudioPcmCallback?,
                               _ eventCallback: KageAudioEventCallback?,
                               _ userData: UnsafeMutableRawPointer?,
                               _ outHandle: UnsafeMutablePointer<UnsafeMutableRawPointer?>?) -> Int32
{
    guard #available(macOS 14.2, *) else { return status(KAGE_AUDIO_ERR_UNSUPPORTED_OS) }
    guard let config, let outHandle, pcmCallback != nil else { return status(KAGE_AUDIO_ERR_INVALID_ARG) }
    guard config.pointee.capture_system_audio || config.pointee.capture_microphone else {
        return status(KAGE_AUDIO_ERR_INVALID_ARG)
    }
    let session = TapSession(config: config.pointee, pcmCallback: pcmCallback,
                             eventCallback: eventCallback, userData: userData)
    let result = session.create()
    guard result == status(KAGE_AUDIO_OK) else { return result }
    outHandle.pointee = Unmanaged.passRetained(session).toOpaque()
    return result
}

@available(macOS 14.2, *)
private func session(_ handle: UnsafeMutableRawPointer) -> TapSession {
    Unmanaged<TapSession>.fromOpaque(handle).takeUnretainedValue()
}

@_cdecl("kage_audio_tap_start")
public func kageAudioTapStart(_ handle: UnsafeMutableRawPointer?) -> Int32 {
    guard #available(macOS 14.2, *) else { return status(KAGE_AUDIO_ERR_UNSUPPORTED_OS) }
    guard let handle else { return status(KAGE_AUDIO_ERR_INVALID_ARG) }
    return session(handle).start()
}

@_cdecl("kage_audio_tap_stop")
public func kageAudioTapStop(_ handle: UnsafeMutableRawPointer?) -> Int32 {
    guard #available(macOS 14.2, *) else { return status(KAGE_AUDIO_ERR_UNSUPPORTED_OS) }
    guard let handle else { return status(KAGE_AUDIO_ERR_INVALID_ARG) }
    return session(handle).stop()
}

@_cdecl("kage_audio_tap_destroy")
public func kageAudioTapDestroy(_ handle: UnsafeMutableRawPointer?) {
    guard #available(macOS 14.2, *), let handle else { return }
    let unmanaged = Unmanaged<TapSession>.fromOpaque(handle)
    unmanaged.takeUnretainedValue().destroy()
    unmanaged.release()
}
