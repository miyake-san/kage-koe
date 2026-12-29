import Foundation
import XCTest
@testable import KageMacStealth

/// Leitura controlada pelo teste e lida da fila do observador.
private final class FakeReading: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false
    private var reads = 0

    func set(_ new: Bool) { lock.withLock { value = new } }
    func read() -> Bool { lock.withLock { reads += 1; return value } }
    var readCount: Int { lock.withLock { reads } }
}

private final class Recorder {
    var events: [Bool] = []
    var onEvent: ((Bool) -> Void)?

    static let callback: ScreenShareWatcher.Callback = { userData, sharing in
        XCTAssertTrue(Thread.isMainThread)
        let recorder = Unmanaged<Recorder>.fromOpaque(userData!).takeUnretainedValue()
        recorder.events.append(sharing)
        recorder.onEvent?(sharing)
    }

    var pointer: UnsafeMutableRawPointer { Unmanaged.passUnretained(self).toOpaque() }
}

@MainActor
final class ScreenShareWatcherTests: XCTestCase {
    private let reading = FakeReading()
    private let recorder = Recorder()
    private let watcher = ScreenShareWatcher()

    override func tearDown() async throws {
        watcher.stop()
    }

    private func start(first: Bool = false) -> Bool {
        reading.set(first)
        return watcher.start(first: first, interval: .milliseconds(5), sample: reading.read,
                             callback: Recorder.callback, userData: recorder.pointer)
    }

    /// Mantém o loop principal rodando até a condição valer.
    private func spin(until condition: () -> Bool, line: UInt = #line) {
        let limit = Date().addingTimeInterval(5)
        while !condition(), Date() < limit {
            RunLoop.main.run(until: Date().addingTimeInterval(0.005))
        }
        XCTAssertTrue(condition(), "tempo esgotado", line: line)
    }

    private func spinForReads(_ extra: Int) {
        let target = reading.readCount + extra
        spin(until: { reading.readCount >= target })
    }

    func testCallsBackOnlyOnChange() {
        XCTAssertTrue(start())
        spinForReads(5)
        XCTAssertEqual(recorder.events, [])
        XCTAssertEqual(watcher.isSharing, false)

        reading.set(true)
        spin(until: { recorder.events == [true] })
        spinForReads(5)
        XCTAssertEqual(recorder.events, [true])
        XCTAssertEqual(watcher.isSharing, true)

        reading.set(false)
        spin(until: { recorder.events == [true, false] })
    }

    func testAlreadySharingAtStart() {
        XCTAssertTrue(start(first: true))
        XCTAssertEqual(watcher.isSharing, true)
        XCTAssertEqual(recorder.events, [])
        spin(until: { recorder.events == [true] })
        spinForReads(5)
        XCTAssertEqual(recorder.events, [true])
    }

    func testNoCallbackAfterStopEvenWithReadingInFlight() {
        XCTAssertTrue(start())
        reading.set(true)
        // Sem rodar o loop principal: o aviso fica na fila, à espera, quando o `stop` chega.
        let target = reading.readCount + 5
        while reading.readCount < target { usleep(1000) }
        watcher.stop()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        XCTAssertEqual(recorder.events, [])
        XCTAssertNil(watcher.isSharing)
    }

    func testCallbackCanHideAllAndStop() {
        recorder.onEvent = { [watcher] _ in
            MainActor.assumeIsolated {
                StealthWindows.hideAll()
                watcher.stop()
            }
        }
        XCTAssertTrue(start())
        reading.set(true)
        spin(until: { recorder.events == [true] })
        reading.set(false)
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        XCTAssertEqual(recorder.events, [true])
        XCTAssertNil(watcher.isSharing)
    }

    func testSecondStartIsRefusedAndRestartWorks() {
        XCTAssertTrue(start())
        XCTAssertFalse(start())
        watcher.stop()
        XCTAssertTrue(start())
        reading.set(true)
        spin(until: { recorder.events == [true] })
    }

    /// Custo de uma leitura real; o número aparece na saída do teste.
    func testRealReadingIsCheap() {
        let sampler = SystemSampler()
        _ = sampler.snapshot()
        let rounds = 50
        let start = clock()
        for _ in 0..<rounds { _ = ScreenShareRule.detect(sampler.snapshot()) }
        let cpuMs = Double(clock() - start) / Double(CLOCKS_PER_SEC) * 1000 / Double(rounds)
        print("leitura do observador: \(String(format: "%.2f", cpuMs)) ms de CPU")
        XCTAssertLessThan(cpuMs, 50)
        // Sem conferir `displays`: com a tela apagada, o macOS não lista nenhum monitor ativo.
        XCTAssertFalse(sampler.snapshot().processes.isEmpty)
    }
}
