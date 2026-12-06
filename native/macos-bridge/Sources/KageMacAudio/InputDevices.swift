// Enumeração e seleção do microfone (RFC 01 §3.1.2: preservar A2DP em fones Bluetooth).
//
// Abrir o microfone de um fone Bluetooth (ex.: Sony WH-1000XM5, AirPods) força o perfil HFP:
// a saída cai de A2DP 44,1/48 kHz estéreo para 16 kHz mono "modo chamada" e o dispositivo se
// reconfigura por ~2–3 s. Isso para o IOProc do Aggregate Device (ancorado na saída) e o
// AVAudioEngine. Por isso, o modo `auto` usa o microfone embutido quando o padrão é Bluetooth.
// Enumerar dispositivos NÃO exige permissão TCC.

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
