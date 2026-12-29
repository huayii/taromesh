//  AccountView.swift
import SwiftUI
import UIKit
import os.log

enum AccountError: LocalizedError {
    case badResponse
    var errorDescription: String? { L10n.t("Server response is missing the token") }
}

struct UserBrand {
    let name: String
    let text: String
    let email: String
    let phone: String
    let logo: UIImage?
}

@MainActor
final class AccountController: ObservableObject {
    private static let log = OSLog(subsystem: "com.taromesh.client", category: "account")
    @Published private(set) var account: String?
    @Published private(set) var role = "Free"
    @Published private(set) var vipLevel = 0
    @Published private(set) var vipDaysLeft: Int?
    @Published private(set) var brand: UserBrand?
    @Published private(set) var busy = false
    /// 提示信息；8 秒后自动消失（避免“正在重启后台服务…”常驻）。
    @Published var message: String? {
        didSet {
            guard let value = message else { return }
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 8_000_000_000)
                if self?.message == value { self?.message = nil }
            }
        }
    }
    @Published var errorMessage: String?
    /// 本地“已退出登录”：只影响界面，不解除服务端绑定（与 macOS 的
    @Published private(set) var signedOut = false {
        didSet { UserDefaults.standard.set(signedOut, forKey: "taromesh.signedOut") }
    }

    init() {
        signedOut = UserDefaults.standard.bool(forKey: "taromesh.signedOut")
    }

    var isLoggedIn: Bool { !(account ?? "").isEmpty }

    func refresh(_ allowRebind: Bool = true) async {
        if signedOut {
            await loadBrand()
            return
        }
        if let payload = try? await IpcClient.shared.call(["cmd": "current_user"], timeout: 15),
           let dict = payload as? [String: Any] {
            let name = dict["account"] as? String
            if let name, !name.isEmpty {
                account = name
                role = (dict["role"] as? String) ?? role
                vipLevel = (dict["vip_level"] as? NSNumber)?.intValue ?? vipLevel
                vipDaysLeft = (dict["vip_days_left"] as? NSNumber)?.intValue
            } else if allowRebind {
                // NE 重启后守护进程会丢掉运行时身份：用配置文件里的 token 恢复。
                let token = ConfigBootstrap.storedUserToken()
                if !token.isEmpty {
                    _ = try? await IpcClient.shared.call(
                        ["cmd": "bind_user", "token": token], timeout: 20
                    )
                    await refresh(false)
                }
            }
        }
        await loadBrand()
    }

    /// 品牌信息由守护进程在信令注册/用户绑定后从 `/api/v1/branding` 拉取；
    func loadBrand(retries: Int = 6) async {
        var dict: [String: Any]?
        for attempt in 0..<max(1, retries) {
            if let payload = try? await IpcClient.shared.call(["cmd": "branding"], timeout: 10),
               let value = payload as? [String: Any] {
                dict = value
                let hasAny = !((value["logo_base64"] as? String) ?? "").isEmpty
                    || !((value["email"] as? String) ?? "").isEmpty
                    || !((value["phone"] as? String) ?? "").isEmpty
                if hasAny || attempt == retries - 1 { break }
            }
            try? await Task.sleep(nanoseconds: 2_000_000_000)
        }
        guard let dict else { return }
        var logo: UIImage?
        if let encoded = dict["logo_base64"] as? String, !encoded.isEmpty,
           let data = Data(base64Encoded: encoded) {
            logo = UIImage(data: data)
        }
        brand = UserBrand(
            name: (dict["name"] as? String) ?? "TaroMesh",
            text: (dict["text"] as? String) ?? "",
            email: (dict["email"] as? String) ?? "",
            phone: (dict["phone"] as? String) ?? "",
            logo: logo
        )
        os_log("品牌信息读取：name=%{public}@ email=%{public}@ phone=%{public}@ logo=%{public}@",
               log: Self.log, type: .info,
               (dict["name"] as? String) ?? "-",
               (dict["email"] as? String) ?? "-",
               (dict["phone"] as? String) ?? "-",
               logo == nil ? "no" : "yes")
    }

    /// 守护进程刚重启时 IPC 会返回“守护进程正在启动，请稍候”；
    private func callWithRetry(_ command: [String: Any], timeout: TimeInterval,
                               attempts: Int = 15) async throws -> Any {
        var lastError: Error = AccountError.badResponse
        for attempt in 0..<max(1, attempts) {
            do {
                return try await IpcClient.shared.call(command, timeout: timeout)
            } catch {
                lastError = error
                let text = error.localizedDescription
                let transient = text.contains("正在启动") || text.contains("starting")
                    || text.contains("不可用") || text.contains("unavailable")
                    || text.contains("已关闭") || text.contains("closed")
                    || text.contains("超时") || text.contains("timed out")
                if !transient || attempt == attempts - 1 { throw error }
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
        }
        throw lastError
    }

    func login(account name: String, password: String, tunnel: TunnelController) async {
        let user = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !user.isEmpty, !password.isEmpty else {
            errorMessage = L10n.t("Enter account and password")
            return
        }
        busy = true
        errorMessage = nil
        message = nil
        defer { busy = false }
        do {
            let payload = try await callWithRetry(
                ["cmd": "login_user", "account": user, "password": password], timeout: 40
            )
            guard let dict = payload as? [String: Any],
                  let token = dict["token"] as? String, !token.isEmpty else {
                throw AccountError.badResponse
            }
            ConfigBootstrap.setUserToken(token)
            signedOut = false
            let logged = (dict["account"] as? String) ?? user
            message = L10n.t("Signed in as {account}; restarting backend service…", ["account": logged])
            tunnel.restart()
            // 等后台服务用新 token 重新注册后再刷新账号/品牌信息。
            try? await Task.sleep(nanoseconds: 6_000_000_000)
            await refresh()
            message = L10n.t("Signed in as {account}", ["account": logged])
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func register(account name: String, password: String,
                  email: String, phone: String, tunnel: TunnelController) async {
        let user = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let mail = email.trimmingCharacters(in: .whitespacesAndNewlines)
        guard user.count >= 3, password.count >= 6 else {
            errorMessage = L10n.t("Account must be at least 3 characters; password at least 6")
            return
        }
        guard !mail.isEmpty else {
            errorMessage = L10n.t("Enter an email (for password recovery)")
            return
        }
        busy = true
        errorMessage = nil
        message = nil
        defer { busy = false }
        do {
            let payload = try await callWithRetry([
                "cmd": "register_user", "account": user, "password": password,
                "email": mail, "phone": phone.trimmingCharacters(in: .whitespacesAndNewlines),
            ], timeout: 40)
            guard let dict = payload as? [String: Any],
                  let token = dict["token"] as? String, !token.isEmpty else {
                throw AccountError.badResponse
            }
            ConfigBootstrap.setUserToken(token)
            signedOut = false
            message = L10n.t("Registered; restarting backend service…")
            tunnel.restart()
            try? await Task.sleep(nanoseconds: 6_000_000_000)
            await refresh()
            message = L10n.t("Registered and signed in")
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// 直接把已有 token 写入配置并重启后台服务（不经过 IPC，守护进程
    func bindToken(_ token: String, tunnel: TunnelController) async {
        let value = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else {
            errorMessage = L10n.t("Enter a token")
            return
        }
        busy = true
        errorMessage = nil
        defer { busy = false }
        ConfigBootstrap.setUserToken(value)
        guard ConfigBootstrap.storedUserToken() == value else {
            errorMessage = L10n.t("Failed to write token to config (App Group is not writable)")
            return
        }
        message = L10n.t("Token written; restarting backend service…")
        tunnel.restart()
        try? await Task.sleep(nanoseconds: 8_000_000_000)
        await refresh()
        message = L10n.t("Token bound")
    }

    /// 调试钩子：TAROMESH_AUTO_LOGIN="账号:密码" 时先重置身份，再用账号密码登录。
    func autoLogin(account name: String, password: String, tunnel: TunnelController) async {
        os_log("自动登录：开始重置本机身份", log: Self.log, type: .info)
        await resetIdentity(tunnel: tunnel)
        os_log("自动登录：重置完成，开始登录 %{public}@", log: Self.log, type: .info, name)
        await login(account: name, password: password, tunnel: tunnel)
        if let error = errorMessage {
            os_log("自动登录失败：%{public}@", log: Self.log, type: .error, error)
        } else {
            os_log("自动登录完成 account=%{public}@ brand=%{public}@",
                   log: Self.log, type: .info, account ?? "-",
                   brand.map { "\($0.name)/\($0.email)/\($0.logo == nil ? "no-logo" : "logo")" } ?? "nil")
        }
    }

    /// 恢复路径：清空本机 Peer ID，让服务端分配一个新 ID。
    func resetIdentity(tunnel: TunnelController) async {
        busy = true
        errorMessage = nil
        message = L10n.t("Resetting local identity…")
        defer { busy = false }
        tunnel.disconnect()
        for _ in 0..<20 {
            if !tunnel.isConnected { break }
            try? await Task.sleep(nanoseconds: 300_000_000)
        }
        ConfigBootstrap.clearNodeId()
        ConfigBootstrap.setUserToken("")
        // Peer 身份已与业务库合并，改为写重置标记：守护进程下次启动时
        // 清除本端 Peer ID（不能像以前那样直接删库文件）。
        if let dataDir = TaroMeshAppGroup.dataDir {
            try? Data().write(to: dataDir.appendingPathComponent("taromesh-reset-identity"))
        }
        tunnel.connect()
        for _ in 0..<30 {
            try? await Task.sleep(nanoseconds: 1_000_000_000)
            if (try? await IpcClient.shared.call(["cmd": "status"], timeout: 5)) != nil {
                break
            }
        }
        account = nil
        role = "Free"
        vipLevel = 0
        vipDaysLeft = nil
        message = L10n.t("Local identity reset; sign in again with your account and password")
        await refresh()
    }

    /// 与 macOS 一致：只清本地界面状态，**不清 config.ini 的 token、不重启**
    func logout(tunnel: TunnelController) {
        signedOut = true
        account = nil
        role = "Free"
        vipLevel = 0
        vipDaysLeft = nil
        message = L10n.t("Signed out (this device stays bound; sign in with another account to switch)")
        errorMessage = nil
    }
}

// MARK: - UI

struct AccountView: View {
    @EnvironmentObject private var tunnel: TunnelController
    @StateObject private var account = AccountController()

    @State private var loginName = ""
    @State private var loginPassword = ""
    @State private var registerName = ""
    @State private var registerPassword = ""
    @State private var registerEmail = ""
    @State private var registerPhone = ""
    @State private var showRegister = false
    @State private var autoLoginDone = false

    var body: some View {
        Form {
            if let brand = account.brand {
                brandSection(brand)
            }

            if account.isLoggedIn {
                loggedInSection
            } else {
                loginSection
                registerSection
            }

            advancedSection

            if let error = account.errorMessage {
                Section { Text(error).foregroundStyle(.red).font(.footnote) }
            }
            if let message = account.message {
                Section { Text(message).foregroundStyle(.green).font(.footnote) }
            }
        }
        .navigationTitle(L10n.t("Account"))
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            Task {
                await account.refresh()
                // 仅调试：TAROMESH_AUTO_LOGIN="账号:密码" 自动恢复并登录一次。
                if !autoLoginDone,
                   let spec = ProcessInfo.processInfo.environment["TAROMESH_AUTO_LOGIN"],
                   !spec.isEmpty {
                    autoLoginDone = true
                    let parts = spec.split(separator: ":", maxSplits: 1).map(String.init)
                    if parts.count == 2 {
                        await account.autoLogin(account: parts[0], password: parts[1],
                                                tunnel: tunnel)
                    }
                }
            }
        }
        // 后台服务重连完成后，守护进程才会重新拉取品牌信息。
        .onChange(of: tunnel.statusText) { text in
            if text == L10n.t("Connected") {
                Task { await account.refresh() }
            }
        }
    }

    private func brandSection(_ brand: UserBrand) -> some View {
        Section {
            HStack(spacing: 12) {
                Button {
                    _ = UpdateManager.openWebsite()
                } label: {
                    if let logo = brand.logo ?? UIImage(named: "BrandLogo") {
                        Image(uiImage: logo)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 48, height: 48)
                            .clipShape(RoundedRectangle(cornerRadius: 10))
                    } else {
                        Image(systemName: "app.dashed")
                            .font(.system(size: 32))
                            .frame(width: 48, height: 48)
                            .foregroundStyle(.secondary)
                    }
                }
                .buttonStyle(.plain)
                VStack(alignment: .leading, spacing: 2) {
                    Text(brand.name).font(.headline)
                    if !brand.text.isEmpty {
                        Text(brand.text).font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
            HStack {
                Button(L10n.t("Open website")) { _ = UpdateManager.openWebsite() }
                Spacer()
                Button(L10n.t("Download client")) { _ = UpdateManager.openDownloadPage() }
            }
            if !brand.email.isEmpty {
                contactRow(L10n.t("Email"), brand.email)
            }
            if !brand.phone.isEmpty {
                contactRow(L10n.t("Phone"), brand.phone)
            }
        } header: {
            Text(L10n.t("Service information"))
        } footer: {
            Text(L10n.t("Provided by the server; may update with account policy after sign-in."))
        }
    }

    private func contactRow(_ title: String, _ value: String) -> some View {
        HStack {
            Text(title)
            Spacer()
            Text(value)
                .foregroundStyle(.secondary)
                .textSelection(.enabled)
        }
    }

    private var loggedInSection: some View {
        Section {
            HStack {
                Text(L10n.t("Username"))
                Spacer()
                Text(account.account ?? "-").font(.body.monospaced())
            }
            HStack {
                Text(L10n.t("Membership"))
                Spacer()
                Text(roleText).foregroundStyle(.secondary)
            }
            if account.vipLevel > 0 {
                HStack {
                    Text(L10n.t("Level"))
                    Spacer()
                    Text(String(repeating: "★", count: max(1, min(10, account.vipLevel))))
                        .foregroundStyle(.orange)
                }
            }
            if let days = account.vipDaysLeft, days > 0 {
                HStack {
                    Text(L10n.t("Days left"))
                    Spacer()
                    Text(L10n.t("{days} days", ["days": days])).foregroundStyle(.secondary)
                }
            }
            Text(L10n.t("To switch accounts, sign in below with another account; this device stays bound."))
                .font(.caption)
                .foregroundStyle(.secondary)
        } header: {
            Text(L10n.t("My account"))
        } footer: {
            Text(L10n.t("Sign-in information is written to the local config and takes effect after the backend service restarts; the node registers under that account."))
        }
    }

    private var roleText: String {
        switch account.role.lowercased() {
        case "vip": return "VIP"
        case "enterprise": return L10n.t("Enterprise user")
        case "admin": return L10n.t("Administrator")
        case "system": return L10n.t("System")
        default: return account.role
        }
    }

    private var advancedSection: some View {
        Section {
            DisclosureGroup(L10n.t("Advanced: identity recovery")) {
                Button(L10n.t("Reset local identity (reassign mesh ID)"), role: .destructive) {
                    Task { await account.resetIdentity(tunnel: tunnel) }
                }
                .disabled(account.busy)
            }
        } footer: {
            Text(L10n.t("Resetting clears the local identity and lets the server assign a new peer ID. The mesh ID changes and you must rejoin meshes. Do not use this under normal circumstances."))
        }
    }

    private var loginSection: some View {
        Section {
            TextField(L10n.t("Username"), text: $loginName)
                .textContentType(.username)
                .autocapitalization(.none)
            SecureField(L10n.t("Password"), text: $loginPassword)
                .textContentType(.password)
            Button {
                Task {
                    await account.login(account: loginName, password: loginPassword, tunnel: tunnel)
                    loginPassword = ""
                }
            } label: {
                HStack {
                    Spacer()
                    if account.busy { ProgressView().padding(.trailing, 6) }
                    Text(L10n.t(account.busy ? "Signing in…" : "Sign in"))
                    Spacer()
                }
            }
            .disabled(account.busy || loginName.isEmpty || loginPassword.isEmpty)
        } header: {
            Text(L10n.t("Sign in"))
        } footer: {
            Text(L10n.t("After sign-in the local node registers under this account (same as macOS)."))
        }
    }

    private var registerSection: some View {
        Section {
            if !showRegister {
                Button(L10n.t("Register new user")) { showRegister = true }
            } else {
                TextField(L10n.t("Account (3-32 letters/digits/_-)"), text: $registerName)
                    .autocapitalization(.none)
                SecureField(L10n.t("Password (at least 6 characters)"), text: $registerPassword)
                TextField(L10n.t("Email (for password recovery)"), text: $registerEmail)
                    .keyboardType(.emailAddress)
                    .autocapitalization(.none)
                TextField(L10n.t("Phone (optional)"), text: $registerPhone)
                    .keyboardType(.phonePad)
                Button {
                    Task {
                        await account.register(
                            account: registerName, password: registerPassword,
                            email: registerEmail, phone: registerPhone, tunnel: tunnel
                        )
                        registerPassword = ""
                    }
                } label: {
                    HStack {
                        Spacer()
                        if account.busy { ProgressView().padding(.trailing, 6) }
                        Text(L10n.t(account.busy ? "Registering…" : "Register and sign in"))
                        Spacer()
                    }
                }
                .disabled(account.busy || registerName.isEmpty || registerPassword.isEmpty)
                Button(L10n.t("Cancel")) { showRegister = false }
                    .foregroundStyle(.secondary)
            }
        } header: {
            Text(L10n.t("Register"))
        }
    }
}
