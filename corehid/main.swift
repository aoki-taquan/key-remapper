// key-remapper-vhid: helper that creates a virtual keyboard/mouse with CoreHID's HIDVirtualDevice.
//
// launchd starts it (its own LaunchDaemon), so that macOS asks for the permission to create a virtual
// keyboard for this helper alone and not for the program that reads the keys. It connects to the socket
// of key-remapper (daemon), receives reports and forwards them as-is to the virtual device.
//   daemon → helper: [type u8][length u16 LE][body]
//           type 0 = init (vendor id u32 LE, product id u32 LE), sent first
//           type 1..4 = keyboard reports (with report id), 5 = pointing
//   helper → daemon (one line each): "ready keyboard" / "ready pointing" / "error ..."
//
// Running it requires a provisioning profile with com.apple.developer.hid.virtual.device
// approved by Apple (see build.sh).

import CoreHID
import Foundation
import Security

let socketPath = "/var/run/key-remapper-vhid.sock"
/// The connection to the daemon, once it has been verified
nonisolated(unsafe) var daemon: Int32 = -1

/// For the log only (launchd sends stderr to the log file)
func log(_ s: String) {
    FileHandle.standardError.write(Data((s + "\n").utf8))
}

/// A status line for the daemon (and the log)
func say(_ s: String) {
    log(s)
    guard daemon >= 0 else { return }
    let line = Array((s + "\n").utf8)
    var sent = 0
    while sent < line.count {
        let n = line[sent...].withUnsafeBytes { write(daemon, $0.baseAddress, $0.count) }
        if n <= 0 { return }
        sent += n
    }
}

// Keyboard: same report layout as Karabiner-DriverKit-VirtualHIDDevice
//   report 1: modifiers(8bit) + reserved(8bit) + keyboard usage x32 (16bit)
//   report 2: consumer usage x32 (16bit)
//   report 3: apple vendor top case usage x32 (16bit)
//   report 4: apple vendor keyboard usage x32 (16bit)
let keyboardDescriptor: [UInt8] = [
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01,             // Usage Page (Generic Desktop), Usage (Keyboard), Collection (Application)
    0x85, 0x01,                                     //   Report ID 1
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7,             //   Usage Page (Keyboard), Usage Min/Max (E0-E7)
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, //   Logical 0-1, size 1, count 8
    0x81, 0x02,                                     //   Input (Data, Var, Abs)
    0x95, 0x01, 0x75, 0x08, 0x81, 0x01,             //   reserved byte
    0x05, 0x07, 0x19, 0x00, 0x2A, 0xFF, 0x00,       //   Usage Page (Keyboard), Usage Min 0, Max 0xFF
    0x15, 0x00, 0x26, 0xFF, 0x00,                   //   Logical 0-255
    0x75, 0x10, 0x95, 0x20, 0x81, 0x00,             //   size 16, count 32, Input (Data, Array)
    0xC0,
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01,             // Usage Page (Consumer), Usage (Consumer Control)
    0x85, 0x02,
    0x19, 0x00, 0x2A, 0xFF, 0x03, 0x15, 0x00, 0x26, 0xFF, 0x03,
    0x75, 0x10, 0x95, 0x20, 0x81, 0x00,
    0xC0,
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01,       // Usage Page (Apple Vendor), Usage (Top Case)
    0x85, 0x03,
    0x05, 0xFF,                                     //   Usage Page (Apple Vendor Top Case = 0x00FF)
    0x19, 0x00, 0x2A, 0xFF, 0x00, 0x15, 0x00, 0x26, 0xFF, 0x00,
    0x75, 0x10, 0x95, 0x20, 0x81, 0x00,
    0xC0,
    0x06, 0x00, 0xFF, 0x09, 0x06, 0xA1, 0x01,       // Usage Page (Apple Vendor), Usage (Keyboard)
    0x85, 0x04,
    0x06, 0x01, 0xFF,                               //   Usage Page (Apple Vendor Keyboard = 0xFF01)
    0x19, 0x00, 0x2A, 0xFF, 0x00, 0x15, 0x00, 0x26, 0xFF, 0x00,
    0x75, 0x10, 0x95, 0x20, 0x81, 0x00,
    0xC0,
]

// Mouse: buttons x32 + X, Y, Wheel, AC Pan (8-bit relative values)
let pointingDescriptor: [UInt8] = [
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01,             // Usage Page (GD), Usage (Mouse), Collection (Application)
    0x09, 0x01, 0xA1, 0x00,                         //   Usage (Pointer), Collection (Physical)
    0x05, 0x09, 0x19, 0x01, 0x29, 0x20,             //     Buttons 1-32
    0x15, 0x00, 0x25, 0x01, 0x95, 0x20, 0x75, 0x01, 0x81, 0x02,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31,             //     X, Y
    0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38,                                     //     Wheel
    0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0x05, 0x0C, 0x0A, 0x38, 0x02,                   //     AC Pan
    0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0xC0, 0xC0,
]

final class Delegate: HIDVirtualDeviceDelegate {
    func hidVirtualDevice(_ device: HIDVirtualDevice, receivedSetReportRequestOfType type: HIDReportType, id: HIDReportID?, data: Data) throws {
        // Ignore output reports such as LEDs
    }

    func hidVirtualDevice(_ device: HIDVirtualDevice, receivedGetReportRequestOfType type: HIDReportType, id: HIDReportID?, maxSize: Int) throws -> Data {
        Data()
    }
}

// Anyone who could feed this helper reports could inject keystrokes through the virtual keyboard.
// The socket is in a directory only root can write to; on top of that, verify that the process on the
// other end is root's key-remapper, signed with a certificate from the same team as us.
func signingTeam(_ code: SecStaticCode) -> String? {
    var info: CFDictionary?
    guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
          let dict = info as? [String: Any] else { return nil }
    return dict[kSecCodeInfoTeamIdentifier as String] as? String
}

func connectToDaemon() -> Int32? {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { return nil }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let path = Array(socketPath.utf8)
    withUnsafeMutableBytes(of: &addr.sun_path) { $0.copyBytes(from: path) }
    let r = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
        }
    }
    if r != 0 {
        close(fd)
        return nil
    }
    return fd
}

func peerIsTrusted(_ fd: Int32) -> Bool {
    var uid: uid_t = 1, gid: gid_t = 1
    guard getpeereid(fd, &uid, &gid) == 0, uid == 0 else { return false }
    var me: SecCode?
    guard SecCodeCopySelf([], &me) == errSecSuccess, let me else { return false }
    var staticMe: SecStaticCode?
    guard SecCodeCopyStaticCode(me, [], &staticMe) == errSecSuccess, let staticMe,
          let team = signingTeam(staticMe) else { return false }
    let reqText = "anchor apple generic and certificate leaf[subject.OU] = \"\(team)\" and identifier \"com.a-taquan.key-remapper\""
    var req: SecRequirement?
    guard SecRequirementCreateWithString(reqText as CFString, [], &req) == errSecSuccess, let req else { return false }
    // The audit token names the process itself, so a reused PID cannot stand in for it
    var token = audit_token_t()
    var len = socklen_t(MemoryLayout<audit_token_t>.size)
    let solLocal: Int32 = 0, localPeerToken: Int32 = 0x006
    guard getsockopt(fd, solLocal, localPeerToken, &token, &len) == 0,
          Int(len) == MemoryLayout<audit_token_t>.size else { return false }
    let tokenData = withUnsafeBytes(of: &token) { Data($0) }
    var peer: SecCode?
    let attrs = [kSecGuestAttributeAudit: tokenData] as CFDictionary
    guard SecCodeCopyGuestWithAttributes(nil, attrs, [], &peer) == errSecSuccess, let peer else { return false }
    guard SecCodeCheckValidity(peer, [], req) == errSecSuccess else { return false }
    // It must also have hardened runtime (rejects a key-remapper with code injected via DYLD_*)
    var peerStatic: SecStaticCode?
    guard SecCodeCopyStaticCode(peer, [], &peerStatic) == errSecSuccess, let peerStatic else { return false }
    var info: CFDictionary?
    guard SecCodeCopySigningInformation(peerStatic, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
          let d = info as? [String: Any], let f = d[kSecCodeInfoFlags as String] as? UInt32,
          f & 0x10000 != 0 else { return false }
    return true
}

// Launch check used by install to verify the signature. If the provisioning profile or entitlement does not match,
// macOS kills the process before it gets here (no virtual device is created)
if CommandLine.arguments.contains("--probe") {
    print("ok")
    exit(0)
}

signal(SIGPIPE, SIG_IGN)

// This process is allowed to control the Mac and is handed every keystroke: fence it off from the network
// (the same profile as the daemon, src/macos/sandbox.rs). Unix sockets keep working, which is all it uses
@_silgen_name("sandbox_init")
func sandboxInit(_ profile: UnsafePointer<CChar>, _ flags: UInt64,
                 _ error: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>) -> Int32
let sandboxProfile = """
(version 1)
(allow default)
(deny network*)
(allow network* (local unix-socket))
(allow network* (remote unix-socket))
(deny network-outbound (literal "/private/var/run/mDNSResponder"))
(deny mach-lookup (global-name "com.apple.dnssd.service"))

"""
var sandboxError: UnsafeMutablePointer<CChar>?
if sandboxInit(sandboxProfile, 0, &sandboxError) == 0 {
    log("network access is blocked by the macOS sandbox")
} else {
    log("warning: could not block network access with the macOS sandbox: \(sandboxError.map { String(cString: $0) } ?? "?")")
}

// How long to stay before exiting after a failure. launchd starts us again, so this is the retry interval:
// once the permission is granted in System Settings, the virtual keyboard comes up by itself
let retryAfter = Duration.seconds(15)

// The daemon may not be up yet (boot, or it is being restarted)
var fd: Int32 = -1
while true {
    if let f = connectToDaemon() {
        fd = f
        break
    }
    try? await Task.sleep(for: .seconds(1))
}
if !peerIsTrusted(fd) {
    log("error refusing to start: the process listening on \(socketPath) is not root's key-remapper signed with a certificate from the same team (reinstall with sudo key-remapper install)")
    try? await Task.sleep(for: retryAfter)
    exit(1)
}
daemon = fd

let delegate = Delegate()
var keyboard: HIDVirtualDevice?
var pointing: HIDVirtualDevice?

@MainActor
func start(vendorID: UInt32, productID: UInt32) async {
    let kbProps = HIDVirtualDevice.Properties(
        descriptor: Data(keyboardDescriptor),
        vendorID: vendorID,
        productID: productID,
        transport: .virtual,
        product: "key-remapper Virtual Keyboard"
    )
    guard let kb = HIDVirtualDevice(properties: kbProps) else {
        // Two things make this fail: macOS has not been told to let this helper control the Mac (it decides
        // that without a dialog), or the entitlement is missing from the signature
        say("error cannot create HIDVirtualDevice (keyboard). Allow /Library/Application Support/key-remapper/key-remapper-vhid.app in System Settings > Privacy & Security > System & App Protection Override (macOS 27.3 and later; `key-remapper doctor` names the list on older versions). If it is allowed, the signature lacks the entitlement com.apple.developer.hid.virtual.device")
        try? await Task.sleep(for: retryAfter)
        exit(1)
    }
    await kb.activate(delegate: delegate)
    keyboard = kb
    say("ready keyboard")

    let ptProps = HIDVirtualDevice.Properties(
        descriptor: Data(pointingDescriptor),
        vendorID: vendorID,
        productID: productID &+ 1,
        transport: .virtual,
        product: "key-remapper Virtual Pointing"
    )
    if let pt = HIDVirtualDevice(properties: ptProps) {
        await pt.activate(delegate: delegate)
        pointing = pt
        say("ready pointing")
    } else {
        say("error cannot create HIDVirtualDevice (pointing)")
    }
}

func le32(_ d: Data, _ at: Int) -> UInt32 {
    let b = [UInt8](d)
    return UInt32(b[at]) | UInt32(b[at + 1]) << 8 | UInt32(b[at + 2]) << 16 | UInt32(b[at + 3]) << 24
}

var buf: [UInt8] = []
do {
    for try await b in FileHandle(fileDescriptor: fd, closeOnDealloc: false).bytes {
        buf.append(b)
        while buf.count >= 3 {
            let len = Int(buf[1]) | (Int(buf[2]) << 8)
            if buf.count < 3 + len { break }
            let kind = buf[0]
            let data = Data(buf[3..<(3 + len)])
            buf.removeFirst(3 + len)
            guard let keyboard else {
                // Nothing but the init frame is acceptable before the devices exist
                guard kind == 0, data.count >= 8 else {
                    say("error protocol: expected the init frame first")
                    exit(1)
                }
                await start(vendorID: le32(data, 0), productID: le32(data, 4))
                continue
            }
            do {
                if kind == 5 {
                    try await pointing?.dispatchInputReport(data: data, timestamp: SuspendingClock.now)
                } else if kind >= 1 && kind <= 4 {
                    try await keyboard.dispatchInputReport(data: data, timestamp: SuspendingClock.now)
                }
            } catch {
                say("error dispatch: \(error)")
            }
        }
    }
} catch {
    log("error socket: \(error)")
}
// The daemon went away: leave, so that the virtual devices disappear with it. launchd starts us again
exit(0)
