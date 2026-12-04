import SwiftUI
import UniformTypeIdentifiers

struct DocumentPicker: UIViewControllerRepresentable {
    let onItemPrepared: @MainActor (TransferItem) -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: false)
        picker.allowsMultipleSelection = true
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ uiViewController: UIDocumentPickerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        private let parent: DocumentPicker

        init(parent: DocumentPicker) {
            self.parent = parent
        }

        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            for url in urls {
                let scoped = url.startAccessingSecurityScopedResource()
                let fileName = url.lastPathComponent
                let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
                let fileSize = (attrs?[.size] as? NSNumber)?.uint64Value ?? 0

                Task { @MainActor in
                    let item = TransferItem(
                        fileName: fileName,
                        fileSize: fileSize,
                        fileURL: url,
                        isSecurityScoped: scoped,
                        isTemporaryCopy: false
                    )
                    self.parent.onItemPrepared(item)
                }
            }
        }
    }
}
