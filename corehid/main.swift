// key-remapper-vhid: helper that creates a virtual keyboard/mouse with CoreHID's HIDVirtualDevice.
//
// Receives reports from key-remapper (daemon) on stdin and forwards them as-is to the virtual device.
//   Input:  [type u8][length u16 LE][report]
//           type 1..4 = keyboard reports (with report id), 5 = pointing
//   Output (stdout, one line each): "ready keyboard" / "ready pointing" / "error ..."
//
// Running it requires a provisioning profile with com.apple.developer.hid.virtual.device
// approved by Apple (see build.sh).

import CoreHID
import Foundation
import Security

func say(_ s: String) {
    print(s)
    fflush(stdout)
}

func argValue(_ name: String, _ def: UInt32) -> UInt32 {
    let a = CommandLine.arguments
    if let i = a.firstIndex(of: name), i + 1 < a.count, let v = UInt32(a[i + 1]) {
        return v
    }
    return def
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

// If anyone could launch this helper, any process could inject keystrokes through the virtual keyboard.
// So verify that the parent process is key-remapper signed with a certificate from the same team as us.
func signingTeam(_ code: SecStaticCode) -> String? {
    var info: CFDictionary?
    guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
          let dict = info as? [String: Any] else { return nil }
    return dict[kSecCodeInfoTeamIdentifier as String] as? String
}

func parentIsTrusted() -> Bool {
    var me: SecCode?
    guard SecCodeCopySelf([], &me) == errSecSuccess, let me else { return false }
    var staticMe: SecStaticCode?
    guard SecCodeCopyStaticCode(me, [], &staticMe) == errSecSuccess, let staticMe,
          let team = signingTeam(staticMe) else { return false }
    let reqText = "anchor apple generic and certificate leaf[subject.OU] = \"\(team)\" and identifier \"com.a-taquan.key-remapper\""
    var req: SecRequirement?
    guard SecRequirementCreateWithString(reqText as CFString, [], &req) == errSecSuccess, let req else { return false }
    // Compare getppid() before and after to make sure the parent did not exit and have its PID reused during the check
    let ppid = getppid()
    guard ppid > 1 else { return false }
    var parent: SecCode?
    let attrs = [kSecGuestAttributePid: NSNumber(value: ppid)] as CFDictionary
    guard SecCodeCopyGuestWithAttributes(nil, attrs, [], &parent) == errSecSuccess, let parent else { return false }
    guard SecCodeCheckValidity(parent, [], req) == errSecSuccess else { return false }
    // The parent must also have hardened runtime (rejects a key-remapper with code injected via DYLD_*)
    var parentStatic: SecStaticCode?
    guard SecCodeCopyStaticCode(parent, [], &parentStatic) == errSecSuccess, let parentStatic else { return false }
    var info: CFDictionary?
    guard SecCodeCopySigningInformation(parentStatic, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
          let d = info as? [String: Any], let f = d[kSecCodeInfoFlags as String] as? UInt32,
          f & 0x10000 != 0 else { return false }
    return getppid() == ppid
}

// Launch check used by install to verify the signature. If the provisioning profile or entitlement does not match,
// macOS kills the process before it gets here (no virtual device is created)
if CommandLine.arguments.contains("--probe") {
    say("ok")
    exit(0)
}

if !parentIsTrusted() {
    say("error refusing to start: parent process is not key-remapper signed with a certificate from the same team (reinstall with sudo key-remapper install --sign)")
    exit(1)
}

let vendorID = argValue("--vendor-id", 0x05AC)
let productID = argValue("--product-id", 0x024F)
let delegate = Delegate()

let kbProps = HIDVirtualDevice.Properties(
    descriptor: Data(keyboardDescriptor),
    vendorID: vendorID,
    productID: productID,
    transport: .virtual,
    product: "key-remapper Virtual Keyboard"
)
guard let keyboard = HIDVirtualDevice(properties: kbProps) else {
    // Two things make this fail: the entitlement is missing from the signature, or macOS denies the process that
    // launched us (key-remapper) permission to post events. The second is decided without a dialog
    say("error cannot create HIDVirtualDevice (keyboard). Allow /Library/Application Support/key-remapper/key-remapper in System Settings > Privacy & Security > System & App Protection Override (macOS 27.3 and later; Accessibility before that). If it is allowed, the signature lacks the entitlement com.apple.developer.hid.virtual.device")
    exit(1)
}
await keyboard.activate(delegate: delegate)
say("ready keyboard")

let ptProps = HIDVirtualDevice.Properties(
    descriptor: Data(pointingDescriptor),
    vendorID: vendorID,
    productID: productID + 1,
    transport: .virtual,
    product: "key-remapper Virtual Pointing"
)
let pointing = HIDVirtualDevice(properties: ptProps)
if let pointing {
    await pointing.activate(delegate: delegate)
    say("ready pointing")
} else {
    say("error cannot create HIDVirtualDevice (pointing)")
}

var buf: [UInt8] = []
do {
    for try await b in FileHandle.standardInput.bytes {
        buf.append(b)
        while buf.count >= 3 {
            let len = Int(buf[1]) | (Int(buf[2]) << 8)
            if buf.count < 3 + len { break }
            let kind = buf[0]
            let data = Data(buf[3..<(3 + len)])
            buf.removeFirst(3 + len)
            do {
                if kind == 5 {
                    try await pointing?.dispatchInputReport(data: data, timestamp: SuspendingClock.now)
                } else {
                    try await keyboard.dispatchInputReport(data: data, timestamp: SuspendingClock.now)
                }
            } catch {
                say("error dispatch: \(error)")
            }
        }
    }
} catch {
    say("error stdin: \(error)")
}
exit(0)
