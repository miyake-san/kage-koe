import CoreGraphics
import XCTest
@testable import KageMacStealth

final class ScreenShareRuleTests: XCTestCase {
    private let display = CGRect(x: 0, y: 0, width: 1512, height: 982)

    private func detect(processes: Set<String> = [],
                        _ windows: (id: String?, layer: Int, bounds: CGRect)...) -> ScreenShareSignal?
    {
        ScreenShareRule.detect(ScreenSnapshot(
            windows: windows.map { .init(bundleID: $0.id, layer: $0.layer, bounds: $0.bounds) },
            processes: processes.union(["Finder", "Dock", "avconferenced"]),
            displays: [display]
        ))
    }

    func testNothingRunning() {
        XCTAssertNil(detect())
        XCTAssertNil(ScreenShareRule.detect(ScreenSnapshot()))
    }

    // MARK: Zoom

    func testZoomSharing() {
        XCTAssertEqual(detect(processes: ["zoom.us", "CptHost"]), .zoomHelper)
        XCTAssertEqual(detect(processes: ["zoom.us"], ("us.zoom.xos", 25, display)), .meetingBorder)
    }

    func testZoomOpenIsNotSharing() {
        XCTAssertNil(detect(processes: ["zoom.us"],
                            ("us.zoom.xos", 0, CGRect(x: 100, y: 100, width: 900, height: 600))))
    }

    func testZoomFullScreenMeetingWithFloatingControlsIsNotSharing() {
        XCTAssertNil(detect(processes: ["zoom.us"],
                            ("us.zoom.xos", 0, display),
                            ("us.zoom.xos", 3, CGRect(x: 400, y: 0, width: 700, height: 60))))
    }

    // MARK: Teams

    func testTeamsSharing() {
        XCTAssertEqual(detect(("com.microsoft.teams2", 3, display)), .meetingBorder)
    }

    func testTeamsBorderOnSecondDisplay() {
        let second = CGRect(x: 1512, y: 0, width: 1920, height: 1080)
        let snapshot = ScreenSnapshot(
            windows: [.init(bundleID: "com.microsoft.teams2", layer: 3, bounds: second)],
            displays: [display, second]
        )
        XCTAssertEqual(ScreenShareRule.detect(snapshot), .meetingBorder)
    }

    func testTeamsOpenOrNotifyingIsNotSharing() {
        XCTAssertNil(detect(("com.microsoft.teams2", 0, display),
                            ("com.microsoft.teams2", 25, CGRect(x: 1150, y: 40, width: 350, height: 120))))
    }

    // MARK: Chrome

    private let bar = CGRect(x: 500, y: 920, width: 520, height: 40)

    func testChromeSharing() {
        XCTAssertEqual(detect(("com.google.Chrome", 25, bar)), .browserBar)
        XCTAssertEqual(detect(("com.google.Chrome.beta", 25, bar)), .browserBar)
        XCTAssertEqual(detect(("com.microsoft.edgemac", 25, bar)), .browserBar)
    }

    func testChromeOpenIsNotSharing() {
        XCTAssertNil(detect(processes: ["Google Chrome"],
                            ("com.google.Chrome", 0, display),
                            // Menu e vídeo flutuante (picture-in-picture).
                            ("com.google.Chrome", 101, CGRect(x: 1200, y: 60, width: 320, height: 60)),
                            ("com.google.Chrome", 3, CGRect(x: 1000, y: 600, width: 480, height: 270))))
    }

    func testSameShapesFromOtherAppsAreNotSharing() {
        XCTAssertNil(detect(("com.apple.dock", 20, display),
                            ("com.google.Chromecast", 25, bar),
                            (nil, 25, bar),
                            (nil, 25, display)))
    }

    // MARK: Captura do sistema

    func testSystemCapture() {
        XCTAssertEqual(detect(processes: ["screencaptureui"]), .systemCapture)
    }
}
