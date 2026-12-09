import AppKit
import DiskArbitration
import IOKit

/// Format the selected mounted volume, not the entire device or its partition map.
@MainActor
extension RemovableFormat {
    private static var busy = false

    static func show(_ url: URL, in window: NSWindow) {
        guard !busy else { return }
        busy = true
        Task { @MainActor in
            defer { busy = false }
            do {
                let target = try await Task.detached { try inspect(url) }.value
                guard window.isVisible, let options = await choose(target, in: window), window.isVisible else { return }
                let progress = NSAlert()
                progress.messageText = String(localized: "Formatting “\(target.name)”…")
                progress.informativeText = String(localized: "Keep the device connected until formatting finishes.")
                let spinner = NSProgressIndicator(frame: NSRect(x: 0, y: 0, width: 24, height: 24))
                spinner.style = .spinning
                spinner.startAnimation(nil)
                progress.accessoryView = spinner
                // A sheet with no actionable buttons while diskutil owns the operation.
                progress.addButton(withTitle: String(localized: "Please wait…")).isEnabled = false
                progress.beginSheetModal(for: window, completionHandler: nil)
                let result = await Task.detached(priority: .userInitiated) {
                    Result { try format(target, options: options) }
                }.value
                if progress.window.sheetParent === window { window.endSheet(progress.window) }
                try result.get()
                let done = NSAlert()
                done.messageText = String(localized: "Format complete")
                done.informativeText = String(localized: "“\(options.name)” was formatted as \(options.filesystem.title).")
                if window.isVisible { _ = await done.beginSheetModal(for: window) } else { done.runModal() }
            } catch {
                let alert = NSAlert()
                alert.alertStyle = .warning
                alert.messageText = String(localized: "Could not format the volume")
                alert.informativeText = error.localizedDescription
                alert.addButton(withTitle: String(localized: "Close"))
                let needsDiskUtility = (error as? Failure)?.needsDiskUtility == true
                if needsDiskUtility {
                    alert.informativeText += "\n\n" + String(localized: "Disk Utility can ask for administrator authorization if needed. Select the intended volume again and check its name and capacity before erasing.")
                    alert.addButton(withTitle: String(localized: "Open Disk Utility"))
                }
                let response = window.isVisible ? await alert.beginSheetModal(for: window) : alert.runModal()
                if needsDiskUtility, response == .alertSecondButtonReturn {
                    NSWorkspace.shared.open(URL(fileURLWithPath: "/System/Applications/Utilities/Disk Utility.app"))
                }
            }
        }
    }

    private static func choose(_ target: Target, in window: NSWindow) async -> Options? {
        let alert = NSAlert()
        alert.messageText = String(localized: "Format “\(target.name)”")
        let capacity = ByteCountFormatter.string(fromByteCount: target.size, countStyle: .file)
        alert.informativeText = String(localized: "Selected volume: \(capacity) · \(target.volume) · \(target.bus)\n\nFormatting permanently deletes all files on this volume. Other partitions are not reformatted. Back up important files first.")
        alert.alertStyle = .critical
        let cancel = alert.addButton(withTitle: String(localized: "Cancel"))
        cancel.keyEquivalent = "\u{1b}"
        let start = alert.addButton(withTitle: String(localized: "Format"))
        start.keyEquivalent = ""
        start.hasDestructiveAction = true

        let formats = NSPopUpButton()
        formats.addItems(withTitles: Filesystem.allCases.map(\.title))
        let name = NSTextField(string: "UNTITLED")
        name.widthAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
        let grid = NSGridView(views: [
            [NSTextField(labelWithString: String(localized: "File system")), formats],
            [NSTextField(labelWithString: String(localized: "Volume label")), name],
        ])
        grid.rowSpacing = 8
        grid.frame.size = grid.fittingSize
        alert.accessoryView = grid
        while await alert.beginSheetModal(for: window) == .alertSecondButtonReturn {
            let filesystem = Filesystem.allCases[max(0, formats.indexOfSelectedItem)]
            let label = name.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
            if filesystem.valid(label) { return Options(filesystem: filesystem, name: label) }
            let invalid = NSAlert()
            invalid.messageText = String(localized: "Invalid volume label")
            invalid.informativeText = String(localized: "Use 1 to 11 ASCII letters, digits, spaces, underscores or hyphens. Start with a letter or digit.")
            _ = await invalid.beginSheetModal(for: window)
            guard window.isVisible else { return nil }
        }
        return nil
    }
}

// These synchronous probes run off the main thread. A deliberately narrow allowlist is used
// instead of treating every device AppKit can eject as a formattable drive.
enum RemovableFormat {
    enum Filesystem: String, CaseIterable, Sendable {
        case exFAT = "ExFAT", fat32 = "FAT32", hfs = "JHFS+"
        nonisolated var title: String { self == .hfs ? "Mac OS Extended (Journaled)" : rawValue }
        nonisolated func valid(_ label: String) -> Bool {
            label.range(of: "^[A-Za-z0-9][A-Za-z0-9 _-]{0,10}$", options: .regularExpression) != nil
        }
    }

    struct Options: Sendable {
        let filesystem: Filesystem
        let name: String
    }

    struct Target: Equatable, Sendable {
        let url: URL
        let volume: String
        let whole: String
        let uuid: UUID
        let mediaID: UInt64
        let deviceID: UInt64
        let size: Int64
        let name: String
        let bus: String
    }

    private enum Failure: LocalizedError {
        case unsupported, changed, diskutil(String)

        var needsDiskUtility: Bool {
            if case .diskutil = self { return true }
            return false
        }

        var errorDescription: String? {
            switch self {
            case .unsupported: return String(localized: "Only mounted, writable USB or SD volumes on supported removable media can be formatted here.")
            case .changed: return String(localized: "The volume was removed, replaced or changed. Nothing was formatted.")
            case .diskutil(let message): return message
            }
        }
    }

    static func mayOffer(_ url: URL) -> Bool {
        guard url.isFileURL, url.deletingLastPathComponent().path == "/Volumes",
              let v = try? url.resourceValues(forKeys: [.volumeIsLocalKey, .volumeIsRemovableKey, .volumeIsEjectableKey]) else { return false }
        guard v.volumeIsLocal == true, v.volumeIsRemovable == true || v.volumeIsEjectable == true,
              let session = DASessionCreate(kCFAllocatorDefault),
              let disk = DADiskCreateFromVolumePath(kCFAllocatorDefault, session, url as CFURL),
              let whole = DADiskCopyWholeDisk(disk),
              let description = DADiskCopyDescription(whole) as? [String: Any],
              description[kDADiskDescriptionMediaRemovableKey as String] as? Bool == true,
              let bus = description[kDADiskDescriptionDeviceProtocolKey as String] as? String else { return false }
        return bus == "Secure Digital" || (bus == "USB" && description[kDADiskDescriptionDeviceInternalKey as String] as? Bool == false)
    }

    nonisolated static func inspect(_ url: URL) throws -> Target {
        guard mayOffer(url) else { throw Failure.unsupported }
        let volume = try info(url.path)
        guard let bsd = volume["DeviceIdentifier"] as? String,
              let whole = volume["ParentWholeDisk"] as? String,
              whole.range(of: "^disk[0-9]+$", options: .regularExpression) != nil,
              bsd.range(of: "^\(whole)s[0-9]+$", options: .regularExpression) != nil,
              volume["WholeDisk"] as? Bool == false,
              volume["PartitionMapPartition"] as? Bool == true,
              volume["MountPoint"] as? String == url.path,
              volume["WritableMedia"] as? Bool == true,
              volume["SystemImage"] as? Bool == false,
              let fs = volume["FilesystemType"] as? String,
              ["msdos", "exfat", "hfs", "ntfs"].contains(fs),
              let content = volume["Content"] as? String,
              ["DOS_FAT_12", "DOS_FAT_16", "DOS_FAT_32", "DOS_FAT_16_S", "DOS_FAT_32_S",
               "Windows_NTFS", "Microsoft Basic Data", "Apple_HFS", "Apple_HFSX",
               "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"].contains(content),
              let uuidText = volume["VolumeUUID"] as? String, let uuid = UUID(uuidString: uuidText),
              let size = volume["Size"] as? Int64, size > 0 else { throw Failure.unsupported }

        let device = try info(whole)
        guard device["DeviceIdentifier"] as? String == whole,
              device["WholeDisk"] as? Bool == true,
              device["VirtualOrPhysical"] as? String == "Physical",
              device["RemovableMedia"] as? Bool == true,
              device["WritableMedia"] as? Bool == true,
              let bus = device["BusProtocol"] as? String,
              bus == "Secure Digital" || (bus == "USB" && device["Internal"] as? Bool == false),
              let mediaID = registryID(bsd), let deviceID = registryID(whole) else { throw Failure.unsupported }

        // An external removable device can itself be the startup disk. Resolve every
        // physical store attached to the system volume, and fail closed if unknown.
        let root = try info("/")
        let bootDisks: [String]
        if let stores = root["APFSPhysicalStores"] as? [[String: Any]], !stores.isEmpty {
            bootDisks = try stores.map {
                guard let id = $0["APFSPhysicalStore"] as? String,
                      let parent = try info(id)["ParentWholeDisk"] as? String else { throw Failure.unsupported }
                return parent
            }
        } else {
            guard let parent = root["ParentWholeDisk"] as? String,
                  try info(parent)["VirtualOrPhysical"] as? String == "Physical" else { throw Failure.unsupported }
            bootDisks = [parent]
        }
        guard !bootDisks.contains(whole), registryID(bsd) == mediaID, registryID(whole) == deviceID else { throw Failure.unsupported }
        return Target(url: url, volume: bsd, whole: whole, uuid: uuid, mediaID: mediaID, deviceID: deviceID,
                      size: size, name: volume["VolumeName"] as? String ?? url.lastPathComponent, bus: bus)
    }

    private nonisolated static func format(_ target: Target, options: Options) throws {
        guard options.filesystem.valid(options.name), (try? inspect(target.url)) == target,
              (try? info(target.uuid.uuidString)["DeviceIdentifier"] as? String) == target.volume,
              registryID(target.volume) == target.mediaID, registryID(target.whole) == target.deviceID else { throw Failure.changed }
        // Use the confirmed volume UUID rather than a reusable disk number. Do not retry
        // a failed destructive operation or run a general-purpose privileged shell.
        _ = try diskutil(["eraseVolume", options.filesystem.rawValue, options.name, target.uuid.uuidString])
    }

    private nonisolated static func registryID(_ bsd: String) -> UInt64? {
        let service = IOServiceGetMatchingService(kIOMainPortDefault, IOBSDNameMatching(kIOMainPortDefault, 0, bsd))
        guard service != IO_OBJECT_NULL else { return nil }
        defer { IOObjectRelease(service) }
        var id: UInt64 = 0
        return IORegistryEntryGetRegistryEntryID(service, &id) == KERN_SUCCESS ? id : nil
    }

    private nonisolated static func info(_ target: String) throws -> [String: Any] {
        guard let values = try PropertyListSerialization.propertyList(from: diskutil(["info", "-plist", target]), format: nil) as? [String: Any] else { throw Failure.unsupported }
        return values
    }

    private nonisolated static func diskutil(_ args: [String]) throws -> Data {
        let process = Process()
        let output = Pipe()
        process.executableURL = URL(fileURLWithPath: "/usr/sbin/diskutil")
        process.arguments = args
        process.standardOutput = output
        process.standardError = output
        process.standardInput = FileHandle.nullDevice
        try process.run()
        let data = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else {
            let message = String(decoding: data.suffix(4096), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            throw Failure.diskutil(message.isEmpty ? String(localized: "Disk Utility could not complete the operation.") : message)
        }
        return data
    }
}
