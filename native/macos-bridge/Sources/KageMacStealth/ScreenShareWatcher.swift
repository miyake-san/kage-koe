import AppKit
import Darwin

/// Lê o sistema sem pedir permissão: não usa `kCGWindowName` nem captura imagem. Não é thread-safe;
/// cada observador tem o seu e o usa de uma thread por vez.
final class SystemSampler {
    /// Consultar o bundle id é a parte cara; só guarda os donos de janelas ainda na tela.
    private var bundleIDs: [pid_t: String?] = [:]

    func snapshot() -> ScreenSnapshot {
        ScreenSnapshot(windows: windows(), processes: processNames(), displays: displays())
    }

    private func windows() -> [ScreenSnapshot.Window] {
        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[CFString: Any]] ?? []
        var seen: [pid_t: String?] = [:]
        let windows = list.compactMap { info -> ScreenSnapshot.Window? in
            guard let layer = info[kCGWindowLayer] as? Int,
                  let pid = info[kCGWindowOwnerPID] as? pid_t, pid != getpid(),
                  let boundsInfo = info[kCGWindowBounds] as? NSDictionary,
                  let bounds = CGRect(dictionaryRepresentation: boundsInfo)
            else { return nil }
            // A regra nunca olha o dono de uma janela comum (camada 0 ou menor).
            guard layer > 0 else { return .init(bundleID: nil, layer: layer, bounds: bounds) }
            let bundleID = bundleIDs[pid]
                ?? NSRunningApplication(processIdentifier: pid)?.bundleIdentifier
            seen[pid] = .some(bundleID)
            return .init(bundleID: bundleID, layer: layer, bounds: bounds)
        }
        bundleIDs = seen
        return windows
    }

    private func processNames() -> Set<String> {
        let estimate = Int(proc_listallpids(nil, 0))
        guard estimate > 0 else { return [] }
        // Folga para processos que nascem entre as duas chamadas.
        var pids = [pid_t](repeating: 0, count: estimate + 64)
        let count = Int(proc_listallpids(&pids, Int32(pids.count * MemoryLayout<pid_t>.size)))
        var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        var names = Set<String>()
        for pid in pids.prefix(max(count, 0)) {
            guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { continue }
            let name = strrchr(path, Int32(UInt8(ascii: "/"))).map { String(cString: $0 + 1) }
            if let name { names.insert(name) }
        }
        return names
    }

    private func displays() -> [CGRect] {
        var ids = [CGDirectDisplayID](repeating: 0, count: 16)
        var count: UInt32 = 0
        guard CGGetActiveDisplayList(UInt32(ids.count), &ids, &count) == .success else { return [] }
        return ids.prefix(Int(count)).map(CGDisplayBounds)
    }
}

/// Observador periódico. As leituras correm numa fila própria; o estado e o callback vivem na thread
/// principal. É isso que garante que nenhum callback chega depois de `stop()` e que o callback pode
/// chamar `hideAll` ou `stop` sem travar.
@MainActor
final class ScreenShareWatcher {
    typealias Callback = @convention(c) (UnsafeMutableRawPointer?, Bool) -> Void

    static let shared = ScreenShareWatcher()

    private struct Session {
        let id: UInt64
        let callback: Callback
        let userData: UnsafeMutableRawPointer?
        let timer: DispatchSourceTimer
        var isSharing: Bool
        /// Último valor avisado; difere de `isSharing` só entre `start` e o primeiro aviso.
        var notified = false
    }

    private let queue = DispatchQueue(label: "kage.stealth.screen-share", qos: .utility)
    private var session: Session?
    private var lastID: UInt64 = 0

    /// `nil` com o observador desligado.
    var isSharing: Bool? { session?.isSharing }

    /// `first` é a leitura inicial, feita por quem chama. Devolve `false` se já estava ligado.
    func start(first: Bool,
               interval: DispatchTimeInterval = .seconds(1),
               sample: @escaping () -> Bool,
               callback: @escaping Callback,
               userData: UnsafeMutableRawPointer?) -> Bool
    {
        guard session == nil else { return false }
        lastID += 1
        let id = lastID

        // Só acorda a thread principal quando a leitura muda. `previous` é usada só na fila.
        var previous = first
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + interval, repeating: interval, leeway: .milliseconds(100))
        timer.setEventHandler { [weak self] in
            let reading = sample()
            guard reading != previous else { return }
            previous = reading
            DispatchQueue.main.async { self?.deliver(reading, to: id) }
        }
        session = Session(id: id, callback: callback, userData: userData, timer: timer, isSharing: first)
        timer.resume()
        if first {
            DispatchQueue.main.async { [weak self] in self?.deliver(true, to: id) }
        }
        return true
    }

    func stop() {
        session?.timer.cancel()
        session = nil
    }

    private func deliver(_ reading: Bool, to id: UInt64) {
        // Uma leitura que já estava a caminho quando o observador foi desligado morre aqui.
        guard var current = session, current.id == id else { return }
        current.isSharing = reading
        let changed = current.notified != reading
        current.notified = reading
        session = current
        // Por último: o callback pode desligar o observador e liberar o contexto.
        if changed { current.callback(current.userData, reading) }
    }
}
