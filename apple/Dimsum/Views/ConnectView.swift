import SwiftUI

struct ConnectView: View {
    @Environment(AppModel.self) private var model
    @State private var address = ""
    @State private var checking = false
    @State private var error: String?

    var body: some View {
        VStack(spacing: 24) {
            Image("Logo").resizable().frame(width: 96, height: 96).clipShape(.rect(cornerRadius: 22))
            Text("Connect to your Dimsum server").font(.title2.bold())
            TextField("Server address, e.g. 192.168.1.20:8096", text: $address)
                .textContentType(.URL)
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .keyboardType(.URL)
                .textFieldStyle(.roundedBorder)
                #endif
                .onSubmit(connect)
            if let error {
                Text(error).foregroundStyle(.red).multilineTextAlignment(.center)
            }
            Button(action: connect) {
                if checking { ProgressView() } else { Text("Connect") }
            }
            .buttonStyle(.borderedProminent)
            .disabled(checking || address.isEmpty)
        }
        .padding(40)
        .frame(maxWidth: 700)
    }

    private func connect() {
        guard let url = AppModel.serverURL(from: address) else {
            error = "That doesn't look like a server address."
            return
        }
        checking = true
        error = nil
        Task {
            do {
                _ = try await API(base: url).libraries()
                model.server = url
            } catch {
                self.error = "Couldn't reach \(url.absoluteString): \(error.localizedDescription)"
            }
            checking = false
        }
    }
}
