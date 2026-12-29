// Captura de áudio do sistema no macOS 14.2+ via Core Audio Process Tap
// (`AudioHardwareCreateProcessTap` / `CATapDescription`) + microfone independente via HAL.
// Evita o indicador de gravação de tela do ScreenCaptureKit e captura daemons sem janela
// (`callservicesd`). Contrato: docs/rfcs/01-audio-stealth.md §3.1 e §3.5.4.A (ADR-0002).
//
// Lições do teste em hardware (2026-12-06, fone Sony WH-1000XM5):
// - O microfone NÃO usa AVAudioEngine: só acessar `engine.inputNode` abre o mic PADRÃO do sistema
//   (o mic Bluetooth HFP do fone), o que reconfigura a saída do fone antes de qualquer troca de
//   dispositivo; e cada engine novo dispara `AVAudioEngineConfigurationChange` (loop de reinícios).
//   Usamos um IOProc C direto no dispositivo escolhido, o mesmo caminho do tap.
// - O Aggregate Device do tap é ancorado nos alto-falantes embutidos (relógio estável), não na
//   saída padrão: trocar AirPods ↔ alto-falante ou o fone entrar em HFP não exige reconstrução
//   (sem "quebra" no áudio) nem muda a taxa do stream.
// - No modo `default` o mic segue a entrada padrão do macOS, fone incluído (T40). O fone fica sem
//   entregar frames por ~2–3 s ao entrar em HFP: o watchdog espera (`micStallLimitMs`), e a lacuna
//   vira silêncio na ingestão. Um dispositivo que falha dá lugar ao anterior ou ao embutido.
//
// Regras de tempo real: o IOProc é uma função `@convention(c)` que lê apenas memória crua
// (`RTContext`), sem ARC, sem locks e sem alocação.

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
    /// `KageMacChannel` deste stream.
    var channel: UInt32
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

private func makeRTContext(channel: KageMacChannel, pcmCallback: KageAudioPcmCallback?,
                           userData: UnsafeMutableRawPointer?) -> UnsafeMutablePointer<RTContext>
{
    let scratch = UnsafeMutablePointer<Float>.allocate(capacity: scratchCapacitySamples)
    scratch.initialize(repeating: 0, count: scratchCapacitySamples)
    let counter = UnsafeMutablePointer<UInt64>.allocate(capacity: 1)
    counter.initialize(to: 0)
    let ctx = UnsafeMutablePointer<RTContext>.allocate(capacity: 1)
    ctx.initialize(to: RTContext(pcmCallback: pcmCallback, userData: userData, channel: UInt32(channel.rawValue),
                                 sampleRateHz: 48_000, scratch: scratch, scratchCapacity: scratchCapacitySamples,
                                 frameCounter: counter))
    return ctx
}

private func freeRTContext(_ ctx: UnsafeMutablePointer<RTContext>) {
    ctx.pointee.scratch.deallocate()
    ctx.pointee.frameCounter.deallocate()
    ctx.deinitialize(count: 1)
    ctx.deallocate()
}

/// IOProc compartilhado (tap do sistema e microfone). Executa no thread *time-constraint* do Core Audio.
private let audioIOProc: AudioDeviceIOProc = { _, _, inInputData, inInputTime, _, _, clientData in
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
        callback(ctx.pointee.userData, ctx.pointee.channel, ctx.pointee.sampleRateHz,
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
    callback(ctx.pointee.userData, ctx.pointee.channel, ctx.pointee.sampleRateHz,
             UInt16(channelCount), UInt32(frames), UnsafePointer(out), hostNs)
    return noErr
}

/// Um stream sem frames por mais que isso é considerado parado e é reconstruído.
private let stallThresholdMs: UInt32 = 1_500
private let watchdogIntervalMs = 500
/// Intervalo mínimo entre reinícios do mesmo stream (evita loop de reconstrução).
private let minRestartIntervalSec: TimeInterval = 3
/// Teto do recuo entre reconstruções do sistema sem nenhum frame entre elas (T33).
private let maxIdleRestartIntervalSec: TimeInterval = 30

/// Intervalo mínimo desde a última reconstrução do áudio do sistema antes da próxima (T33).
///
/// `idleRestarts` conta as reconstruções por falta de frames feitas desde o último frame visto.
/// Sem nada tocando, o tap global não entrega frames, e reconstruir o Aggregate Device não muda
/// isso: o recuo dobra a cada tentativa ociosa (3 s, 6 s, 12 s, 24 s, depois 30 s). Basta um frame
/// para a contagem voltar a 0, e um stall depois de frames fluindo volta a ser tratado assim que
/// passa de `stallThresholdMs` (respeitado o mínimo de sempre, `minRestartIntervalSec`).
///
/// | `idleRestarts` | 0   | 1   | 2   | 3    | 4    | ≥ 5  |
/// |----------------|-----|-----|-----|------|------|------|
/// | intervalo      | 3 s | 3 s | 6 s | 12 s | 24 s | 30 s |
func idleRestartIntervalSec(idleRestarts: Int) -> TimeInterval {
    guard idleRestarts > 1 else { return minRestartIntervalSec }
    let doublings = min(idleRestarts - 1, 16) // 3 s × 2^16 já passa do teto; evita estouro
    return min(minRestartIntervalSec * Double(1 << doublings), maxIdleRestartIntervalSec)
}

/// Lê `KAGE_TAP_WATCHDOG` (T33, diagnóstico). `off`, `0`, `false` ou `no` desligam só a
/// reconstrução do áudio do sistema por falta de frames, para testar se o tap volta sozinho quando
/// o áudio começa. A troca de taxa e o watchdog do microfone continuam ativos.
func tapStallRestartEnabled(_ value: String?) -> Bool {
    guard let value else { return true }
    let normalized = value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    return !["off", "0", "false", "no"].contains(normalized)
}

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

// MARK: - Sessão de captura

@available(macOS 14.2, *)
final class TapSession {
    private let captureSystem: Bool
    private let captureMic: Bool
    private let excludeSelf: Bool
    private let targetPIDs: [pid_t]
    private let micSelection: KageMicSelection
    private let micDeviceUID: String?
    private let eventCallback: KageAudioEventCallback?
    private let userData: UnsafeMutableRawPointer?

    /// Fila serial de controle: todas as mutações de estado acontecem aqui.
    private let control = DispatchQueue(label: "dev.miyake.kagekoe.audio.ctrl")

    // Sistema (Process Tap + Aggregate Device privado)
    private var tapID = AudioObjectID(kAudioObjectUnknown)
    private var tapUUID = UUID()
    private var aggregateID = AudioObjectID(kAudioObjectUnknown)
    /// `true` quando o aggregate está ancorado nos alto-falantes embutidos (troca de saída não o afeta).
    private var anchoredOnBuiltIn = false
    private var systemProcID: AudioDeviceIOProcID?
    private let systemCtx: UnsafeMutablePointer<RTContext>

    // Microfone (IOProc direto no dispositivo escolhido)
    private var micDeviceID = AudioObjectID(kAudioObjectUnknown)
    private var micProcID: AudioDeviceIOProcID?
    private let micCtx: UnsafeMutablePointer<RTContext>
    private var micTransport = KAGE_TRANSPORT_UNKNOWN
    private var micOpenedAt = Date.distantPast
    /// Chegou algum frame desde a última abertura do microfone.
    private var micSawFrames = false

    // Modo `default`: seguir a entrada padrão do sistema (T40, ver `InputDevices.swift`).
    private var followsDefaultInput: Bool { captureMic && micSelection == KAGE_MIC_SYSTEM_DEFAULT }
    /// Último padrão do sistema tratado, mesmo que ele tenha falhado e o mic esteja em outro.
    private var followedDefaultID = AudioObjectID(kAudioObjectUnknown)
    /// Último dispositivo aberto (não é zerado ao parar) e o que estava em uso antes dele.
    private var lastMicID = AudioObjectID(kAudioObjectUnknown)
    private var previousMicID = AudioObjectID(kAudioObjectUnknown)
    /// Não abriram, ou não ficaram estáveis, desde a última troca de padrão.
    private var rejectedMics: Set<AudioObjectID> = []
    private var failedMicOpens: [AudioObjectID: Int] = [:]
    /// Ordem da última tentativa de abertura de cada dispositivo (alternância).
    private var micAttempts: [AudioObjectID: Int] = [:]
    private var micAttemptCount = 0
    /// Quando tentar de novo o padrão que falhou ao abrir uma vez.
    private var defaultMicRetryAt: Date?

    /// Microfone suspenso (taxa mudou, reabertura pendente): nenhum áudio é entregue.
    private var micSuspendedAt: Date?
    private var micRateWatch = MicRateWatch()
    /// IOProc sem callback de PCM: mantém o dispositivo ligado (o fone em HFP) sem entregar áudio.
    private var micHoldID = AudioObjectID(kAudioObjectUnknown)
    private var micHoldProcID: AudioDeviceIOProcID?
    private let micHoldCtx: UnsafeMutablePointer<RTContext>

    /// Último microfone mostrado ao usuário (`KAGE_EVENT_DEVICE_SWITCHED`).
    private var announcedMicID = AudioObjectID(kAudioObjectUnknown)
    /// Já avisou que nenhum microfone funciona; vale até um deles ficar estável.
    private var noMicNotified = false

    private var outputListener: AudioObjectPropertyListenerBlock?
    private var inputListener: AudioObjectPropertyListenerBlock?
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
    private var micHealth = MicHealth()
    /// Reconstruções do sistema por falta de frames desde o último frame visto (recuo, T33).
    private var systemIdleRestarts = 0
    /// `false` com `KAGE_TAP_WATCHDOG=off`: o sistema não é reconstruído por falta de frames.
    private let systemStallRestartEnabled =
        tapStallRestartEnabled(ProcessInfo.processInfo.environment["KAGE_TAP_WATCHDOG"])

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
        self.eventCallback = eventCallback
        self.userData = userData
        systemCtx = makeRTContext(channel: KAGE_CHANNEL_SYSTEM_AUDIO, pcmCallback: pcmCallback, userData: userData)
        micCtx = makeRTContext(channel: KAGE_CHANNEL_LOCAL_MIC, pcmCallback: pcmCallback, userData: userData)
        micHoldCtx = makeRTContext(channel: KAGE_CHANNEL_LOCAL_MIC, pcmCallback: nil, userData: nil)
    }

    deinit {
        freeRTContext(systemCtx)
        freeRTContext(micCtx)
        freeRTContext(micHoldCtx)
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
            let micAuth = AVCaptureDevice.authorizationStatus(for: .audio)
            if captureMic, micAuth == .denied || micAuth == .restricted {
                return status(KAGE_AUDIO_ERR_TCC_DENIED)
            }
            if captureSystem {
                let s = startSystemIO()
                guard s == status(KAGE_AUDIO_OK) else { return s }
                installOutputListener()
                watchTargetPIDs()
            }
            if captureMic {
                // Antes de abrir: uma troca durante a abertura fica na fila e é tratada em seguida.
                if followsDefaultInput { installInputListener() }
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
        // Relógio: alto-falantes embutidos (estáveis); sem eles (ex.: Mac mini), a saída padrão.
        let clockUID: String
        if let builtIn = builtInOutputDevice() {
            clockUID = builtIn.uid
            anchoredOnBuiltIn = true
        } else if let output = defaultOutputDevice(), let uid = stringProperty(output, kAudioDevicePropertyDeviceUID) {
            clockUID = uid
            anchoredOnBuiltIn = false
        } else {
            return status(KAGE_AUDIO_ERR_AGGREGATE_FAILED)
        }

        let aggUUID = UUID().uuidString
        let description: [String: Any] = [
            kAudioAggregateDeviceNameKey: "KageKoeAgg-\(aggUUID)",
            kAudioAggregateDeviceUIDKey: "dev.miyake.kagekoe.agg.\(aggUUID)",
            kAudioAggregateDeviceMainSubDeviceKey: clockUID,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: clockUID]],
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
        // A taxa real do stream é a do aggregate (o tap é compensado para ela), não a do tap.
        let rate = deviceNominalRateHz(newAggregate)
        if rate > 0 { systemCtx.pointee.sampleRateHz = rate }
        return status(KAGE_AUDIO_OK)
    }

    private func startSystemIO() -> Int32 {
        guard aggregateID != kAudioObjectUnknown else { return status(KAGE_AUDIO_ERR_AGGREGATE_FAILED) }
        guard let procID = startIOProc(on: aggregateID, ctx: systemCtx) else {
            return status(KAGE_AUDIO_ERR_IOPROC_FAILED)
        }
        systemProcID = procID
        return status(KAGE_AUDIO_OK)
    }

    private func stopSystemIO() {
        stopIOProc(&systemProcID, on: aggregateID)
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

    private func startIOProc(on device: AudioObjectID, ctx: UnsafeMutablePointer<RTContext>) -> AudioDeviceIOProcID? {
        var procID: AudioDeviceIOProcID?
        guard AudioDeviceCreateIOProcID(device, audioIOProc, ctx, &procID) == noErr, let procID else { return nil }
        guard AudioDeviceStart(device, procID) == noErr else {
            AudioDeviceDestroyIOProcID(device, procID)
            return nil
        }
        return procID
    }

    private func stopIOProc(_ procID: inout AudioDeviceIOProcID?, on device: AudioObjectID) {
        guard let id = procID else { return }
        AudioDeviceStop(device, id)
        // Bloqueia até o último callback em voo terminar: depois disso o RTContext pode mudar.
        AudioDeviceDestroyIOProcID(device, id)
        procID = nil
    }

    private func stopAllLocked() {
        watchdog?.cancel()
        watchdog = nil
        removeOutputListener()
        removeInputListener()
        pidSources.forEach { $0.cancel() }
        pidSources.removeAll()
        stopMic()
        releaseMicHold()
        defaultMicRetryAt = nil
        stopSystemIO()
        running = false
    }

    // MARK: Microfone via HAL (IOProc direto, sem AVAudioEngine)

    /// Fila de controle, com o microfone parado. Abre o dispositivo da seleção configurada.
    private func startMic() -> Int32 {
        if followsDefaultInput { return startDefaultMic() }
        guard let device = resolveMicDevice(selection: micSelection, uid: micDeviceUID) else {
            releaseMicHold()
            warnNoMic("microfone não encontrado (seleção \(micSelection.rawValue), uid \(micDeviceUID ?? "-"))")
            return status(KAGE_AUDIO_ERR_INVALID_ARG)
        }
        let result = openMic(device)
        if let failure = result.failure {
            releaseMicHold()
            warnNoMic(failure)
        }
        return result.status
    }

    private func warnMic(_ detail: String) {
        guard !noMicNotified else { return }
        emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_LOCAL_MIC, 0, detail)
    }

    /// Nenhum microfone funciona: um aviso só, até algum ficar estável ou o padrão mudar.
    private func warnNoMic(_ detail: String) {
        warnMic(detail)
        noMicNotified = true
        announcedMicID = AudioObjectID(kAudioObjectUnknown)
    }

    /// Modo `default`: abre a entrada padrão do sistema. Se ela falhar, usa o dispositivo atual, o
    /// anterior ou o embutido, com aviso (`defaultMicCandidates`).
    private func startDefaultMic() -> Int32 {
        let unknown = AudioObjectID(kAudioObjectUnknown)
        let devices = inputDevices()
        let systemDefault = defaultInputDeviceID().flatMap { id in devices.first { $0.id == id } }
        // Um padrão que ainda não aparece na lista não conta como tratado: `followDefaultInput`
        // tenta de novo no próximo tique do watchdog.
        followedDefaultID = systemDefault?.id ?? unknown
        defaultMicRetryAt = nil
        let inUseBefore = lastMicID
        let candidates = defaultMicCandidates(devices, defaultID: followedDefaultID, currentID: lastMicID,
                                              previousID: previousMicID, rejected: rejectedMics,
                                              attempts: micAttempts)
        var failures: [String] = []
        var firstError = status(KAGE_AUDIO_ERR_INVALID_ARG)
        for device in candidates {
            if rejectedMics.contains(device.id) {
                // Só sobraram os rejeitados: avisa antes de abrir, para não anunciar cada tentativa.
                warnNoMic("nenhum microfone está entregando áudio de forma estável; a gravação continua "
                    + "e novas tentativas serão feitas")
            }
            let result = openMic(device)
            if let failure = result.failure {
                if failures.isEmpty { firstError = result.status }
                failures.append(failure)
                failedMicOpens[device.id, default: 0] += 1
                if failedMicOpens[device.id, default: 0] >= maxFailedMicOpens {
                    rejectedMics.insert(device.id)
                } else if device.id == followedDefaultID {
                    defaultMicRetryAt = Date().addingTimeInterval(micSettleSec)
                }
                continue
            }
            if device.id != followedDefaultID, !failures.isEmpty || device.id != inUseBefore {
                let why = failures.isEmpty
                    ? "\(systemDefault?.name ?? "entrada padrão") não está entregando áudio de forma estável"
                    : failures.joined(separator: "; ")
                let retry = defaultMicRetryAt == nil ? "" : "; nova tentativa em \(Int(micSettleSec)) s"
                warnMic("\(why); a gravação segue com \(device.name)\(retry)")
            }
            return result.status
        }
        releaseMicHold()
        warnNoMic(failures.isEmpty ? "nenhum microfone disponível" : failures.joined(separator: "; "))
        return firstError
    }

    /// Abre `device` e registra o estado. `failure` traz o motivo quando não abre.
    private func openMic(_ device: InputDevice) -> (status: Int32, failure: String?) {
        guard inputStreamIsFloat32(device.id) else {
            return (status(KAGE_AUDIO_ERR_INVALID_ARG),
                    "\(device.name): formato de entrada não é Float32 (ainda não suportado)")
        }
        micAttemptCount += 1
        micAttempts[device.id] = micAttemptCount
        let rate = deviceNominalRateHz(device.id)
        micCtx.pointee.sampleRateHz = rate > 0 ? rate : 48_000
        // Antes de iniciar: os frames que chegarem durante a abertura já contam.
        lastMicFrames = kage_ffi_counter_load(micCtx.pointee.frameCounter)
        guard let procID = startIOProc(on: device.id, ctx: micCtx) else {
            return (status(KAGE_AUDIO_ERR_IOPROC_FAILED), "falha ao iniciar \(device.name)")
        }
        micDeviceID = device.id
        micProcID = procID
        micTransport = device.transport
        micOpenedAt = Date()
        micSawFrames = false
        micStallMs = 0
        releaseMicHold()
        micHealth.opened(newDevice: device.id != lastMicID, rejected: rejectedMics.contains(device.id))
        if device.id != lastMicID {
            previousMicID = lastMicID
            lastMicID = device.id
        }
        announceMic(device.name)
        // Iniciar o dispositivo pode mudar a taxa dele (o fone entra em HFP): confere de novo.
        let rateNow = deviceNominalRateHz(device.id)
        if rateNow > 0, rateNow != micCtx.pointee.sampleRateHz { suspendMic(newRate: rateNow) }
        return (status(KAGE_AUDIO_OK), nil)
    }

    /// Informa qual microfone está sendo gravado, só quando ele muda. Enquanto nenhum funciona, as
    /// tentativas não são anunciadas: o que ficar estável é (`checkMic`).
    private func announceMic(_ name: String) {
        guard !noMicNotified, micDeviceID != announcedMicID else { return }
        announcedMicID = micDeviceID
        emit(KAGE_EVENT_DEVICE_SWITCHED, KAGE_CHANNEL_LOCAL_MIC, micCtx.pointee.sampleRateHz, name)
    }

    private func stopMic() {
        stopIOProc(&micProcID, on: micDeviceID)
        micDeviceID = AudioObjectID(kAudioObjectUnknown)
        micSuspendedAt = nil
    }

    /// Para de entregar áudio, porque a taxa informada nos blocos não vale mais: a lacuna vira
    /// silêncio na ingestão. O dispositivo continua ligado, para o fone não sair do HFP e recomeçar
    /// a troca. `checkMic` reabre quando a taxa se confirma.
    private func suspendMic(newRate: UInt32) {
        _ = holdMicDevice(micDeviceID)
        stopIOProc(&micProcID, on: micDeviceID)
        micSuspendedAt = Date()
        micRateWatch = MicRateWatch()
        _ = micRateWatch.confirm(newRate)
    }

    /// Mantém `device` ligado sem entregar áudio. `false` se ele não inicia.
    private func holdMicDevice(_ device: AudioObjectID) -> Bool {
        releaseMicHold()
        guard let procID = startIOProc(on: device, ctx: micHoldCtx) else { return false }
        micHoldID = device
        micHoldProcID = procID
        return true
    }

    private func releaseMicHold() {
        stopIOProc(&micHoldProcID, on: micHoldID)
        micHoldID = AudioObjectID(kAudioObjectUnknown)
    }

    // MARK: Watchdog de vida: reconstrói streams parados ou com taxa alterada

    private func startWatchdog() {
        lastSystemFrames = kage_ffi_counter_load(systemCtx.pointee.frameCounter)
        systemStallMs = 0
        micStallMs = 0
        systemIdleRestarts = 0
        let timer = DispatchSource.makeTimerSource(queue: control)
        timer.schedule(deadline: .now() + .milliseconds(watchdogIntervalMs),
                       repeating: .milliseconds(watchdogIntervalMs))
        timer.setEventHandler { [weak self] in self?.checkStreams() }
        timer.resume()
        watchdog = timer
    }

    private func checkStreams() {
        guard running else { return }
        let step = UInt32(watchdogIntervalMs)
        if captureSystem {
            let frames = kage_ffi_counter_load(systemCtx.pointee.frameCounter)
            if frames == lastSystemFrames {
                systemStallMs += step
            } else {
                systemStallMs = 0
                systemIdleRestarts = 0 // frames fluindo: o próximo stall é tratado em 1,5 s
            }
            lastSystemFrames = frames
            let rate = deviceNominalRateHz(aggregateID)
            if rate > 0, rate != systemCtx.pointee.sampleRateHz {
                restartSystem(stalledMs: 0, reason: "taxa do áudio do sistema mudou para \(rate) Hz")
            } else if systemStallRestartEnabled,
                      systemStallMs >= stallThresholdMs,
                      Date().timeIntervalSince(lastSystemRestart)
                      >= idleRestartIntervalSec(idleRestarts: systemIdleRestarts)
            {
                // Sem frames desde a última reconstrução: a próxima espera mais (recuo).
                systemIdleRestarts += 1
                restartSystem(stalledMs: systemStallMs, reason: "áudio do sistema sem frames")
            }
        }
        if captureMic {
            followDefaultInput() // rede de segurança do listener
            retryDefaultMic()
            checkMic(step: step)
        }
    }

    private func checkMic(step: UInt32) {
        let frames = kage_ffi_counter_load(micCtx.pointee.frameCounter)
        if frames == lastMicFrames {
            micStallMs += step
        } else {
            micStallMs = 0
            micSawFrames = true
        }
        if micHealth.tick(gotFrames: frames != lastMicFrames, stepMs: step) {
            rejectedMics.remove(micDeviceID)
            failedMicOpens[micDeviceID] = nil
            if noMicNotified {
                noMicNotified = false
                announceMic(inputDevices().first { $0.id == micDeviceID }?.name ?? "microfone")
            }
        }
        lastMicFrames = frames

        let now = Date()
        let sinceRestart = now.timeIntervalSince(lastMicRestart)
        // O recuo só vale no modo `default`, em que a troca de padrão reabre o mic na hora.
        let intervalSec = followsDefaultInput
            ? idleRestartIntervalSec(idleRestarts: micHealth.idleRestarts) : minRestartIntervalSec

        let rate = micDeviceID == kAudioObjectUnknown ? 0 : deviceNominalRateHz(micDeviceID)
        if rate > 0, micSuspendedAt != nil || rate != micCtx.pointee.sampleRateHz {
            guard let suspendedAt = micSuspendedAt else {
                suspendMic(newRate: rate)
                return
            }
            // Uma taxa que nunca se repete não segura o mic para sempre: conta como instável.
            let settled = micRateWatch.confirm(rate) || now.timeIntervalSince(suspendedAt) >= micSettleSec
            let allowed = followsDefaultInput && noMicNotified
                ? sinceRestart >= intervalSec
                : micRateRestartAllowed(recentRestarts: micHealth.rateRestarts, sinceLastSec: sinceRestart,
                                        minIntervalSec: minRestartIntervalSec)
            guard settled, allowed else { return }
            countMicRestart(rateChanged: true, silent: false)
            restartMic(stalledMs: 0, reason: "taxa do microfone mudou para \(rate) Hz")
            return
        }

        let limitMs = micProcID == nil ? stallThresholdMs : micStallLimitMs(
            transport: micTransport, sawFrames: micSawFrames,
            sinceOpenSec: now.timeIntervalSince(micOpenedAt), normalMs: stallThresholdMs)
        guard micStallMs >= limitMs, sinceRestart >= intervalSec else { return }
        countMicRestart(rateChanged: false, silent: micProcID != nil && !micSawFrames)
        restartMic(stalledMs: micStallMs, reason: "microfone sem frames")
    }

    /// Conta o reinício e, no modo `default`, rejeita o dispositivo que não se estabiliza.
    private func countMicRestart(rateChanged: Bool, silent: Bool) {
        let giveUp = micHealth.restarting(rateChanged: rateChanged, silent: silent)
        if giveUp, followsDefaultInput, micDeviceID != kAudioObjectUnknown { rejectedMics.insert(micDeviceID) }
    }

    /// Nova tentativa do padrão que falhou ao abrir uma vez. Ele é ligado em paralelo, sem entregar
    /// áudio: o mic atual só para se o novo realmente iniciar.
    private func retryDefaultMic() {
        guard let retryAt = defaultMicRetryAt, Date() >= retryAt, micSuspendedAt == nil else { return }
        defaultMicRetryAt = nil
        guard micProcID != nil, micDeviceID != followedDefaultID else { return }
        guard holdMicDevice(followedDefaultID) else {
            rejectedMics.insert(followedDefaultID)
            warnMic("a entrada padrão falhou de novo ao iniciar; a gravação segue no microfone atual")
            return
        }
        lastMicRestart = Date()
        stopMic()
        _ = startMic()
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

    /// Fila de controle. Reabre o microfone (resolvendo a seleção de novo: o dispositivo pode ter sumido).
    private func restartMic(stalledMs: UInt32, reason: String) {
        lastMicRestart = Date()
        micStallMs = 0
        stopMic()
        // Se nada abrir, `startMic` já avisou.
        if startMic() == status(KAGE_AUDIO_OK) {
            emit(KAGE_EVENT_STREAM_RESTARTED, KAGE_CHANNEL_LOCAL_MIC, stalledMs, reason)
        }
    }

    // MARK: Troca da entrada padrão (só no modo `default`) — fora do thread RT

    private func installInputListener() {
        guard inputListener == nil else { return }
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            self?.followDefaultInput()
        }
        var addr = address(kAudioHardwarePropertyDefaultInputDevice)
        if AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &addr, control, block) == noErr {
            inputListener = block
        }
    }

    private func removeInputListener() {
        guard let block = inputListener else { return }
        var addr = address(kAudioHardwarePropertyDefaultInputDevice)
        AudioObjectRemovePropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &addr, control, block)
        inputListener = nil
    }

    /// Fila de controle. Reabre o microfone se a entrada padrão do sistema mudou. Pode ser chamado
    /// à vontade: avisos repetidos para o mesmo dispositivo não fazem nada (`defaultInputAction`).
    private func followDefaultInput() {
        guard running, followsDefaultInput, let defaultID = defaultInputDeviceID() else { return }
        switch defaultInputAction(defaultID: defaultID, followedID: followedDefaultID, openID: micDeviceID) {
        case .ignore:
            return
        case .adopt:
            followedDefaultID = defaultID
            forgetMicFailures()
        case .reopen:
            // Fone recém-conectado: pode levar um instante até expor os canais de entrada. O mic
            // atual continua gravando, e o watchdog volta aqui no próximo tique.
            guard inputDevices().contains(where: { $0.id == defaultID }) else { return }
            forgetMicFailures()
            micHealth = MicHealth()
            noMicNotified = false
            lastMicRestart = Date()
            stopMic()
            _ = startMic() // emite a troca ou o aviso; se nada abrir, o watchdog tenta de novo
        }
    }

    private func forgetMicFailures() {
        rejectedMics.removeAll()
        failedMicOpens.removeAll()
        defaultMicRetryAt = nil
    }

    // MARK: Troca de dispositivo de saída (AirPods ↔ alto-falantes) — fora do thread RT

    private func installOutputListener() {
        guard outputListener == nil else { return }
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            self?.handleDefaultOutputChanged()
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
    private func handleDefaultOutputChanged() {
        guard running, captureSystem else { return }
        let name = defaultOutputDevice().flatMap { stringProperty($0, kAudioObjectPropertyName) } ?? "desconhecido"
        if anchoredOnBuiltIn {
            // O relógio do aggregate não mudou: nada a reconstruir, o tap continua sem interrupção.
            emit(KAGE_EVENT_DEVICE_SWITCHED, KAGE_CHANNEL_SYSTEM_AUDIO, systemCtx.pointee.sampleRateHz, name)
            return
        }
        stopSystemIO()
        destroyAggregate()
        guard createAggregate() == status(KAGE_AUDIO_OK), startSystemIO() == status(KAGE_AUDIO_OK) else {
            emit(KAGE_EVENT_DEVICE_DISCONNECTED, KAGE_CHANNEL_SYSTEM_AUDIO, 0, "falha ao reconstruir aggregate")
            return
        }
        emit(KAGE_EVENT_DEVICE_SWITCHED, KAGE_CHANNEL_SYSTEM_AUDIO, systemCtx.pointee.sampleRateHz, name)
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
