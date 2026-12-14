import UIKit

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private let app = AppModel()

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.overrideUserInterfaceStyle = UIUserInterfaceStyle(rawValue: UserDefaults.standard.integer(forKey: "appearance")) ?? .unspecified
        window.tintColor = Palette.accent
        self.window = window
        app.onSignOut = { [weak self] in
            guard let self else { return }
            self.app.leaveDemo()
            self.showRoot(animated: true)
        }
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: "-wallpaper"), i + 1 < args.count {
            if args[i + 1] == "none" {
                WallpaperStore.remove()
            } else if let image = UIImage(contentsOfFile: args[i + 1]) {
                WallpaperStore.set(image, name: (args[i + 1] as NSString).lastPathComponent)
            }
        }
        if let i = args.firstIndex(of: "-wallpaper-effect"), i + 1 < args.count,
           let effect = WallpaperStore.allEffects.first(where: { WallpaperStore.key($0) == args[i + 1] }) {
            WallpaperStore.effect = effect
        }
        if args.contains("-lab") {
            window.rootViewController = MainTabController.nav(TranscriptLabViewController())
        } else {
            showRoot(animated: false)
        }
        window.makeKeyAndVisible()
        handleIncomingPairURLs(connectionOptions.urlContexts)

        #if DEBUG
        if args.contains("-voice-preview") {
            app.voice.preview()
            if args.contains("-voice-stage") {
                DispatchQueue.main.async { [app] in window.rootViewController?.presentVoiceStage(app: app, source: nil) }
            }
        }
        #endif
        showOnboardingIfNeeded()
        #if DEBUG
        TerminalProbe.runIfAsked(app: app, router: window.rootViewController as? AppRouter)
        #endif
        if let router = window.rootViewController as? AppRouter, let i = args.firstIndex(of: "-route"), i + 1 < args.count {
            let route = args[i + 1]
            DispatchQueue.main.async {
                if route.hasPrefix("chat:") { router.openSession(String(route.dropFirst(5))) }
                if route == "new" { router.presentNewSession(prompt: nil) }
                if route == "more" { router.showSettings() }
                if route == "search" { router.showSearch() }
                #if DEBUG
                if route.hasPrefix("providers") || route.hasPrefix("accounts") { self.openDebugRoute(route) }
                #endif
            }
        }
    }

    @MainActor private func showOnboardingIfNeeded(animated: Bool = true) {
        let args = ProcessInfo.processInfo.arguments
        let forced = args.firstIndex(of: "-onboarding")
        // The transcript lab is a developer harness, not the app: never cover it.
        guard !args.contains("-lab") else { return }
        guard app.isSignedIn, forced != nil || OnboardingViewController.shouldShow(for: app) else { return }
        var step = OnboardingViewController.Step.appearance
        if let i = forced, i + 1 < args.count {
            step = OnboardingViewController.Step(name: args[i + 1]) ?? .appearance
        }
        let onboarding = OnboardingViewController(app: app, step: step)
        onboarding.onFinish = { [weak self] startSession in
            guard startSession, let router = self?.window?.rootViewController as? AppRouter else { return }
            router.presentNewSession(prompt: nil)
        }
        DispatchQueue.main.async { [weak self] in
            self?.window?.rootViewController?.present(onboarding, animated: animated && !args.contains("-onboarding"))
        }
    }

    #if DEBUG
    @MainActor private func openDebugRoute(_ route: String) {
        guard let root = window?.rootViewController else { return }
        let parts = route.split(separator: ":").map(String.init)
        if parts.first == "providers" {
            return root.present(UINavigationController(rootViewController: ProvidersViewController(app: app, target: parts.dropFirst().first)), animated: false)
        }
        if parts.first == "accounts", let harness = parts.dropFirst().first, let host = app.hostOptions.first {
            let nav = UINavigationController(rootViewController: ProvidersViewController(app: app, target: host.id))
            nav.pushViewController(
                AgentAccountsViewController(app: app, target: .device(id: host.id, name: host.name, harness: harness, label: harness)),
                animated: false
            )
            return root.present(nav, animated: false)
        }
    }
    #endif

    private func showRoot(animated: Bool) {
        guard let window else { return }
        let root: UIViewController = SplitRootController(app: app)
        if let old = window.rootViewController, old.presentedViewController != nil {
            old.dismiss(animated: false)
        }
        guard animated, window.rootViewController != nil else {
            window.rootViewController = root
            return
        }
        UIView.transition(with: window, duration: 0.35, options: [.transitionCrossDissolve, .allowAnimatedContent]) {
            window.rootViewController = root
        }
    }

    func scene(_ scene: UIScene, openURLContexts URLContexts: Set<UIOpenURLContext>) {
        if handleIncomingPairURLs(URLContexts) { return }
        guard URLContexts.contains(where: { $0.url.scheme == "zeronium" && $0.url.host == "voice" }),
              app.voice.live, let root = window?.rootViewController
        else { return }
        root.presentVoiceStage(app: app, source: nil)
    }

    @discardableResult
    private func handleIncomingPairURLs(_ contexts: Set<UIOpenURLContext>) -> Bool {
        guard let pairURL = contexts.first(where: { $0.url.scheme == "zeronium" && $0.url.host == "pair" })?.url else {
            return false
        }
        let uri = pairURL.absoluteString
        Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                try await self.app.redeemPairing(uri: uri)
                let alert = UIAlertController(title: "Device Paired", message: "Direct peer connection established.", preferredStyle: .alert)
                alert.addAction(UIAlertAction(title: "OK", style: .default))
                self.window?.rootViewController?.present(alert, animated: true)
            } catch {
                let alert = UIAlertController(title: "Pairing Failed", message: error.localizedDescription, preferredStyle: .alert)
                alert.addAction(UIAlertAction(title: "OK", style: .default))
                self.window?.rootViewController?.present(alert, animated: true)
            }
        }
        return true
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        PowerPolicy.shared.setActive(true)
    }

    func sceneWillResignActive(_ scene: UIScene) {
        PowerPolicy.shared.setActive(false)
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        app.didEnterBackground()
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        app.willEnterForeground()
    }
}
