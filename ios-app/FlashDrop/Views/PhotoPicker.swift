import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

struct PhotoPicker: UIViewControllerRepresentable {
    let onItemPrepared: @MainActor (TransferItem) -> Void
    @Environment(\.dismiss) private var dismiss

    func makeUIViewController(context: Context) -> PHPickerViewController {
        var config = PHPickerConfiguration()
        config.selectionLimit = 0
        config.filter = nil
        config.preferredAssetRepresentationMode = .current
        let picker = PHPickerViewController(configuration: config)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ uiViewController: PHPickerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    final class Coordinator: NSObject, PHPickerViewControllerDelegate {
        private let parent: PhotoPicker

        init(parent: PhotoPicker) {
            self.parent = parent
        }

        func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
            picker.dismiss(animated: true)
            guard !results.isEmpty else { return }

            for result in results {
                let provider = result.itemProvider
                let typeID: String
                if provider.hasItemConformingToTypeIdentifier(UTType.movie.identifier) {
                    typeID = UTType.movie.identifier
                } else if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
                    typeID = UTType.image.identifier
                } else {
                    typeID = provider.registeredTypeIdentifiers.first ?? UTType.item.identifier
                }

                provider.loadFileRepresentation(forTypeIdentifier: typeID) { tempURL, _ in
                    guard let tempURL else { return }
                    let fileName = tempURL.lastPathComponent
                    let scratchDir = FileManager.default.temporaryDirectory
                        .appendingPathComponent("flashdrop_send", isDirectory: true)
                    try? FileManager.default.createDirectory(at: scratchDir, withIntermediateDirectories: true)
                    let clonedURL = scratchDir.appendingPathComponent("\(UUID().uuidString)_\(fileName)")

                    do {
                        // APFS copyItem clones large videos instantaneously with zero extra space
                        try FileManager.default.copyItem(at: tempURL, to: clonedURL)
                        let attrs = try FileManager.default.attributesOfItem(atPath: clonedURL.path)
                        let fileSize = (attrs[.size] as? NSNumber)?.uint64Value ?? 0
                        Task { @MainActor in
                            let item = TransferItem(
                                fileName: fileName,
                                fileSize: fileSize,
                                fileURL: clonedURL,
                                isSecurityScoped: false,
                                isTemporaryCopy: true
                            )
                            self.parent.onItemPrepared(item)
                        }
                    } catch {
                        // Skip unreadable asset
                    }
                }
            }
        }
    }
}
