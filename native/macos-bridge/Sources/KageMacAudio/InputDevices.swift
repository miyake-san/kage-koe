// Enumeração e seleção do microfone.
//
// Abrir o microfone de um fone Bluetooth (ex.: Sony WH-1000XM5, AirPods) força o perfil HFP:
// a saída cai de A2DP 44,1/48 kHz estéreo para 16 kHz mono "modo chamada" e o dispositivo se
// reconfigura por ~2–3 s, durante os quais o microfone não entrega frames.
//
// - `default` (padrão do KageKoe, decisão do mantenedor de 2026-12-24): segue a entrada padrão do
//   macOS, fone incluído, e aceita esse custo. O tap não é afetado: o Aggregate Device é ancorado
//   nos alto-falantes embutidos, e o mic é um IOProc direto (sem AVAudioEngine).
// - `auto`: usa o microfone embutido quando o padrão é Bluetooth (preserva o A2DP) ou virtual.
//
// As decisões de "seguir o padrão" são funções puras no fim deste arquivo; quem as executa é o
// `TapSession`. Enumerar dispositivos NÃO exige permissão TCC.

import CoreAudio
import Foundation
import KageMacFFI

struct InputDevice {
    let id: AudioObjectID
    let uid: String
    let name: String
    let transport: KageTransportKind
    let inputChannels: UInt32
    let nominalSampleRateHz: UInt32
}

private let systemObject = AudioObjectID(kAudioObjectSystemObject)
private let ownAggregatePrefix = "dev.miyake.kagekoe.agg."

private func propertyAddress(_ selector: AudioObjectPropertySelector,
                             _ scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal)
    -> AudioObjectPropertyAddress
{
    AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
}

private func readString(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> String? {
    var addr = propertyAddress(selector)
    var value: Unmanaged<CFString>?
    var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
    let err = withUnsafeMutablePointer(to: &value) { AudioObjectGetPropertyData(object, &addr, 0, nil, &size, $0) }
    guard err == noErr, let value else { return nil }
    return value.takeRetainedValue() as String
}

private func readUInt32(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> UInt32? {
    var addr = propertyAddress(selector)
    var value: UInt32 = 0
    var size = UInt32(MemoryLayout<UInt32>.size)
    return AudioObjectGetPropertyData(object, &addr, 0, nil, &size, &value) == noErr ? value : nil
}

private func inputChannelCount(_ device: AudioObjectID) -> UInt32 {
    channelCount(device, kAudioObjectPropertyScopeInput)
}

private func channelCount(_ device: AudioObjectID, _ scope: AudioObjectPropertyScope) -> UInt32 {
    var addr = propertyAddress(kAudioDevicePropertyStreamConfiguration, scope)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(device, &addr, 0, nil, &size) == noErr, size > 0 else { return 0 }
    let raw = UnsafeMutableRawPointer.allocate(byteCount: Int(size), alignment: MemoryLayout<AudioBufferList>.alignment)
    defer { raw.deallocate() }
    guard AudioObjectGetPropertyData(device, &addr, 0, nil, &size, raw) == noErr else { return 0 }
    let list = UnsafeMutableAudioBufferListPointer(raw.assumingMemoryBound(to: AudioBufferList.self))
    return list.reduce(0) { $0 + $1.mNumberChannels }
}

private func nominalRate(_ device: AudioObjectID) -> UInt32 {
    var addr = propertyAddress(kAudioDevicePropertyNominalSampleRate)
    var rate: Float64 = 0
    var size = UInt32(MemoryLayout<Float64>.size)
    guard AudioObjectGetPropertyData(device, &addr, 0, nil, &size, &rate) == noErr else { return 0 }
    return UInt32(rate.rounded())
}

private func transportKind(_ device: AudioObjectID) -> KageTransportKind {
    switch readUInt32(device, kAudioDevicePropertyTransportType) {
    case kAudioDeviceTransportTypeBuiltIn: return KAGE_TRANSPORT_BUILT_IN
    case kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE: return KAGE_TRANSPORT_BLUETOOTH
    case kAudioDeviceTransportTypeUSB: return KAGE_TRANSPORT_USB
    case kAudioDeviceTransportTypeVirtual: return KAGE_TRANSPORT_VIRTUAL
    case .none: return KAGE_TRANSPORT_UNKNOWN
    default: return KAGE_TRANSPORT_OTHER
    }
}

/// Taxa nominal atual de um dispositivo (0 se indisponível).
func deviceNominalRateHz(_ device: AudioObjectID) -> UInt32 {
    nominalRate(device)
}

/// `true` se o formato virtual de entrada (o que o IOProc recebe) é Float32 PCM.
func inputStreamIsFloat32(_ device: AudioObjectID) -> Bool {
    var addr = propertyAddress(kAudioDevicePropertyStreamFormat, kAudioObjectPropertyScopeInput)
    var asbd = AudioStreamBasicDescription()
    var size = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
    guard AudioObjectGetPropertyData(device, &addr, 0, nil, &size, &asbd) == noErr else { return false }
    return asbd.mFormatID == kAudioFormatLinearPCM && asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && asbd.mBitsPerChannel == 32
}

/// Saída embutida (alto-falantes do Mac): relógio estável para o Aggregate Device do tap. Ao
/// contrário da saída padrão, nunca troca de perfil (Bluetooth HFP) nem some (fone desconectado).
func builtInOutputDevice() -> (id: AudioObjectID, uid: String)? {
    var addr = propertyAddress(kAudioHardwarePropertyDevices)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(systemObject, &addr, 0, nil, &size) == noErr else { return nil }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    guard AudioObjectGetPropertyData(systemObject, &addr, 0, nil, &size, &ids) == noErr else { return nil }
    for id in ids where transportKind(id) == KAGE_TRANSPORT_BUILT_IN
        && channelCount(id, kAudioObjectPropertyScopeOutput) > 0
    {
        if let uid = readString(id, kAudioDevicePropertyDeviceUID) { return (id, uid) }
    }
    return nil
}

func defaultInputDeviceID() -> AudioObjectID? {
    var addr = propertyAddress(kAudioHardwarePropertyDefaultInputDevice)
    var device = AudioObjectID(kAudioObjectUnknown)
    var size = UInt32(MemoryLayout<AudioObjectID>.size)
    let err = AudioObjectGetPropertyData(systemObject, &addr, 0, nil, &size, &device)
    return err == noErr && device != kAudioObjectUnknown ? device : nil
}

/// Dispositivos com canais de entrada (exclui os Aggregate Devices privados do próprio KageKoe).
func inputDevices() -> [InputDevice] {
    var addr = propertyAddress(kAudioHardwarePropertyDevices)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(systemObject, &addr, 0, nil, &size) == noErr else { return [] }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    guard AudioObjectGetPropertyData(systemObject, &addr, 0, nil, &size, &ids) == noErr else { return [] }

    return ids.compactMap { id in
        let channels = inputChannelCount(id)
        guard channels > 0, let uid = readString(id, kAudioDevicePropertyDeviceUID),
              !uid.hasPrefix(ownAggregatePrefix)
        else { return nil }
        return InputDevice(id: id, uid: uid, name: readString(id, kAudioObjectPropertyName) ?? uid,
                           transport: transportKind(id), inputChannels: channels,
                           nominalSampleRateHz: nominalRate(id))
    }
}

/// Escolha do modo `auto`: o padrão do sistema, exceto quando ele é
/// - Bluetooth: abrir o mic força o HFP e degrada/reconfigura o fone;
/// - virtual (ex.: Perssua, BlackHole, Loopback): é um "meio de campo" de outro app, não a sua voz.
/// Nesses casos usa o mic embutido; sem ele, o primeiro dispositivo físico disponível.
func autoMicChoice(_ devices: [InputDevice]) -> InputDevice? {
    let avoided: Set<UInt32> = [KAGE_TRANSPORT_BLUETOOTH.rawValue, KAGE_TRANSPORT_VIRTUAL.rawValue]
    let builtIn = devices.first { $0.transport == KAGE_TRANSPORT_BUILT_IN }
    if let defaultID = defaultInputDeviceID(), let def = devices.first(where: { $0.id == defaultID }),
       !avoided.contains(def.transport.rawValue)
    {
        return def
    }
    return builtIn
        ?? devices.first { !avoided.contains($0.transport.rawValue) }
        ?? devices.first
}

/// Resolve a seleção configurada para um dispositivo concreto (`nil` = não encontrado).
func resolveMicDevice(selection: KageMicSelection, uid: String?) -> InputDevice? {
    let devices = inputDevices()
    switch selection {
    case KAGE_MIC_SYSTEM_DEFAULT:
        guard let defaultID = defaultInputDeviceID() else { return nil }
        return devices.first { $0.id == defaultID }
    case KAGE_MIC_DEVICE_UID:
        return devices.first { $0.uid == uid }
    default:
        return autoMicChoice(devices)
    }
}

// MARK: - Seguir a entrada padrão (T40): decisões puras, sem HAL

/// O que fazer quando a entrada padrão do sistema é `defaultID`.
enum DefaultInputAction: Equatable {
    /// O padrão já foi tratado (aviso repetido, ou um padrão que falhou e já teve fallback).
    case ignore
    /// O novo padrão já é o dispositivo aberto: só registrar, sem reabrir.
    case adopt
    /// Abrir o novo padrão.
    case reopen
}

/// `followedID` é o último padrão tratado; `openID`, o dispositivo aberto agora (ou
/// `kAudioObjectUnknown`). Compara IDs, não UIDs: um fone que some e volta ganha um ID novo, e o
/// IOProc antigo não serve mais.
func defaultInputAction(defaultID: AudioObjectID, followedID: AudioObjectID,
                        openID: AudioObjectID) -> DefaultInputAction
{
    if defaultID == kAudioObjectUnknown || defaultID == followedID { return .ignore }
    return defaultID == openID ? .adopt : .reopen
}

/// Ordem em que o modo `default` tenta abrir o microfone: padrão do sistema, dispositivo atual,
/// anterior e embutido, só os que existem em `devices` e sem repetir. Os `rejected` (não abriram ou
/// não ficaram estáveis desde a última troca de padrão) vão para o fim, começando pelo que está há
/// mais tempo sem tentativa (`attempts`: ordem da última abertura). Assim um dispositivo ruim não
/// passa na frente de um que funciona e, se todos foram rejeitados, há alternância entre eles.
func defaultMicCandidates(_ devices: [InputDevice], defaultID: AudioObjectID, currentID: AudioObjectID,
                          previousID: AudioObjectID, rejected: Set<AudioObjectID>,
                          attempts: [AudioObjectID: Int]) -> [InputDevice]
{
    let builtInID = devices.first { $0.transport == KAGE_TRANSPORT_BUILT_IN }?.id
    var ordered: [InputDevice] = []
    for id in [defaultID, currentID, previousID, builtInID ?? AudioObjectID(kAudioObjectUnknown)] {
        guard let device = devices.first(where: { $0.id == id }),
              !ordered.contains(where: { $0.id == id })
        else { continue }
        ordered.append(device)
    }
    let lastResort = ordered.filter { rejected.contains($0.id) }
        .sorted { attempts[$0.id, default: 0] < attempts[$1.id, default: 0] }
    return ordered.filter { !rejected.contains($0.id) } + lastResort
}

/// Tempo que um dispositivo de partida lenta tem para se estabilizar depois de aberto (o fone leva
/// ~2–3 s para entrar em HFP).
let micSettleSec: TimeInterval = 5

/// Tempo sem frames (ms) a partir do qual o microfone é considerado parado.
///
/// Embutido e USB começam na hora: `normalMs`. Os demais (Bluetooth em especial) têm
/// `micSettleSec` até o 1º frame, e a mesma folga para pausas logo depois de abrir. Reabrir no
/// meio da troca para HFP recomeçaria a troca, e o watchdog entraria em laço.
func micStallLimitMs(transport: KageTransportKind, sawFrames: Bool, sinceOpenSec: TimeInterval,
                     normalMs: UInt32) -> UInt32
{
    if transport == KAGE_TRANSPORT_BUILT_IN || transport == KAGE_TRANSPORT_USB { return normalMs }
    return !sawFrames || sinceOpenSec < micSettleSec ? UInt32(micSettleSec * 1_000) : normalMs
}

/// Falhas ao abrir até rejeitar o dispositivo. A 1ª pode ser passageira (fone recém-conectado): o
/// padrão ganha outra tentativa depois de `micSettleSec`, com o fallback gravando enquanto isso.
let maxFailedMicOpens = 2

/// Saúde do microfone aberto. Um dispositivo só volta a ser confiável depois de `stableMs` de frames
/// sem interrupção: um bloco isolado entre dois reinícios não zera nada.
struct MicHealth: Equatable {
    static let stableMs: UInt32 = 10_000
    /// Aberturas sem nenhum frame, e reinícios de qualquer causa, até desistir do dispositivo.
    static let maxSilentOpens = 2
    static let maxUnstableRestarts = 3

    /// Reinícios (parada ou taxa) desde o último período estável, para o recuo.
    private(set) var idleRestarts = 0
    /// Os causados por troca de taxa, para `micRateRestartAllowed`.
    private(set) var rateRestarts = 0
    private(set) var silentOpens = 0
    private(set) var unstableRestarts = 0
    private(set) var flowMs: UInt32 = 0

    /// Um tique do watchdog. `true` quando o dispositivo está estável (e as contagens zeram).
    mutating func tick(gotFrames: Bool, stepMs: UInt32) -> Bool {
        flowMs = gotFrames ? flowMs + stepMs : 0
        guard flowMs >= Self.stableMs else { return false }
        self = MicHealth()
        flowMs = Self.stableMs
        return true
    }

    /// Conta um reinício. `silent`: nenhum frame desde a abertura. `true` = desistir do dispositivo.
    mutating func restarting(rateChanged: Bool, silent: Bool) -> Bool {
        idleRestarts += 1
        unstableRestarts += 1
        if rateChanged { rateRestarts += 1 }
        if silent { silentOpens += 1 }
        return silentOpens >= Self.maxSilentOpens || unstableRestarts >= Self.maxUnstableRestarts
    }

    /// Um dispositivo abriu. Outro dispositivo começa do zero, mas mantém o recuo se já tinha sido
    /// rejeitado (alternância entre dispositivos ruins).
    mutating func opened(newDevice: Bool, rejected: Bool) {
        flowMs = 0
        guard newDevice else { return }
        let restarts = rejected ? idleRestarts : 0
        self = MicHealth()
        idleRestarts = restarts
    }
}

/// Confirma uma taxa nova só depois de vê-la em 2 tiques seguidos (o fone passa por taxas
/// intermediárias ao entrar em HFP).
struct MicRateWatch {
    private var rateHz: UInt32 = 0
    private var seen = 0

    mutating func confirm(_ rate: UInt32) -> Bool {
        seen = rate == rateHz ? seen + 1 : 1
        rateHz = rate
        return seen >= 2
    }
}

/// `true` se o microfone pode ser reaberto agora por troca de taxa. As 3 primeiras de uma sequência
/// não esperam; se a taxa continuar oscilando, no máximo uma a cada `minIntervalSec`. Enquanto
/// espera, o microfone está suspenso: nada é entregue com a taxa errada.
func micRateRestartAllowed(recentRestarts: Int, sinceLastSec: TimeInterval,
                           minIntervalSec: TimeInterval) -> Bool
{
    recentRestarts < 3 || sinceLastSec >= minIntervalSec
}

@_cdecl("kage_audio_list_input_devices")
public func kageAudioListInputDevices(_ callback: KageInputDeviceCallback?, _ userData: UnsafeMutableRawPointer?) -> Int32 {
    let devices = inputDevices()
    let defaultID = defaultInputDeviceID()
    let auto = autoMicChoice(devices)
    guard let callback else { return Int32(devices.count) }
    for d in devices {
        d.uid.withCString { uid in
            d.name.withCString { name in
                callback(userData, uid, name, UInt32(d.transport.rawValue), d.inputChannels,
                         d.nominalSampleRateHz, d.id == defaultID, d.id == auto?.id)
            }
        }
    }
    return Int32(devices.count)
}
