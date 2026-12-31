import Foundation
import Network

/// Tells the core when the network comes back or changes (Wi-Fi to cellular, another
/// Wi-Fi). The connections made before are dead then, and nothing says so: a request on
/// one waits out its time limit, and a retry waits for its turn.
@MainActor
final class NetworkWatch {
    static let shared = NetworkWatch()
    private let monitor = NWPathMonitor()
    /// What Glass was last connected through; nil while there's no network.
    private var current: String?
    /// What the core's connections were made on.
    private var told: String?
    private var settling: Task<Void, Never>?

    func start(store: Store) {
        monitor.pathUpdateHandler = { [weak self, weak store] path in
            let now = Self.name(path)
            Task { @MainActor in
                guard let self, let store else { return }
                self.changed(to: now, store: store)
            }
        }
        monitor.start(queue: .global(qos: .utility))
    }

    /// The network that's used first, with its gateways (which tell one Wi-Fi from another).
    private nonisolated static func name(_ path: NWPath) -> String? {
        guard path.status == .satisfied, let first = path.availableInterfaces.first else { return nil }
        return ([first.name] + path.gateways.map { "\($0)" }.sorted()).joined(separator: " ")
    }

    private func changed(to now: String?, store: Store) {
        let was = current
        current = now
        settling?.cancel()
        guard let now else { return }
        guard let told else {
            // At launch: what the core is connecting on already.
            self.told = now
            return
        }
        guard now != told || was == nil else { return }
        // Once it has held for a moment: leaving a Wi-Fi goes back and forth for a while.
        settling = Task { @MainActor in
            try? await Task.sleep(for: .seconds(1))
            guard !Task.isCancelled else { return }
            self.told = now
            store.core.networkChanged()
        }
    }
}
