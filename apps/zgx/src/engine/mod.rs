pub mod lists;
pub mod manager;
pub mod rpc;

use std::{
    any::Any,
    cell::{Cell, RefCell},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    rc::Rc,
    time::{Duration, Instant},
};

use serde_json::{Value as Json, json};
use zgx_desktop::{TaskSpawner, WindowContext};

use manager::{Config, Spawner};
use rpc::{DialError, Rpc};

const CONNECT_WAIT: Duration = Duration::from_secs(20);
/// How long something else may answer on the engine's port before the window says so: an
/// engine that is starting refuses the old token for a moment too.
const TAKEN_AFTER: Duration = Duration::from_secs(8);

type Listener = Rc<dyn Fn(&Rpc)>;
type TakenListener = Rc<dyn Fn(Option<u16>)>;

pub async fn local_device(rpc: &Rpc) -> Option<String> {
    ask_until_answered(
        || rpc.call("LocalDevice", json!({})),
        || rpc.is_closed(),
        |wait| Box::pin(zgx::timer::sleep(wait)),
    )
    .await
}

async fn ask_until_answered<A, AF>(
    ask: A,
    closed: impl Fn() -> bool,
    sleep: impl Fn(Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>,
) -> Option<String>
where
    A: Fn() -> AF,
    AF: std::future::Future<Output = Result<Json, String>>,
{
    let mut wait = Duration::from_millis(250);
    loop {
        if closed() {
            return None;
        }
        if let Ok(answer) = ask().await
            && let Some(id) = answer["deviceId"].as_str()
        {
            return Some(id.to_owned());
        }
        sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(5));
    }
}

pub struct Engine {
    config: Result<Config, manager::Refusal>,
    /// The port the engine last answered on: the config's, or its `old_port`.
    port: Cell<Option<u16>>,
    taken_since: Cell<Option<Instant>>,
    taken: Cell<bool>,
    taken_listeners: RefCell<Vec<TakenListener>>,
    rpc: RefCell<Option<Rpc>>,
    listeners: RefCell<Vec<Listener>>,
    answered: Cell<bool>,
    down_since: Cell<Instant>,
    unreachable_listeners: RefCell<Vec<Rc<dyn Fn()>>>,
    tasks: RefCell<Option<TaskSpawner>>,
    supervising: Cell<bool>,
    spawner: RefCell<Spawner>,
}

thread_local! {
    static ENGINE: Rc<Engine> = Rc::new(Engine::new());
}

pub fn data_dir() -> Option<std::path::PathBuf> {
    get().data_dir()
}

pub fn get() -> Rc<Engine> {
    ENGINE.with(Rc::clone)
}

pub fn install(cx: &mut WindowContext) {
    let engine = get();
    *engine.tasks.borrow_mut() = Some(cx.tasks.clone());
    if !engine.supervising.get() {
        engine.supervising.set(true);
        cx.tasks.spawn(engine.clone().supervise());
    }
}

pub fn start_ahead() {
    let engine = get();
    if let Ok(config) = &engine.config
        && !zeronium_launch::data_dir_held(&config.data_dir)
    {
        engine.spawner.borrow_mut().start_if_due(config);
    }
}

/// Runs a handler the connection's task calls. A panic in it would end that task: calls already
/// made would never be answered, and later ones would find no engine until the app restarts.
fn contained(handler: impl FnOnce()) -> Result<(), Box<dyn Any + Send>> {
    catch_unwind(AssertUnwindSafe(handler))
}

/// Lets a contained panic go on from a task of its own, so the window still shows its banner.
fn raise(panic: Box<dyn Any + Send>) {
    get().spawn(async move {
        resume_unwind(panic);
    });
}

fn contain(handler: impl FnOnce()) {
    if let Err(panic) = contained(handler) {
        raise(panic);
    }
}

struct Supervising(Rc<Engine>);

impl Drop for Supervising {
    fn drop(&mut self) {
        self.0.supervising.set(false);
        self.0.rpc.borrow_mut().take();
        self.0.down_since.set(Instant::now());
    }
}

impl Engine {
    fn new() -> Self {
        let config = Config::from_env();
        match &config {
            Ok(config) => eprintln!("zeronium-zgx: engine: {}", config.describe()),
            Err(why) => eprintln!("zeronium-zgx: engine: refused ({why}); nothing that needs it works"),
        }
        Self::with(config)
    }

    fn with(config: Result<Config, manager::Refusal>) -> Self {
        Self {
            config,
            port: Cell::new(None),
            taken_since: Cell::new(None),
            taken: Cell::new(false),
            taken_listeners: RefCell::default(),
            rpc: RefCell::default(),
            listeners: RefCell::default(),
            answered: Cell::new(false),
            down_since: Cell::new(Instant::now()),
            unreachable_listeners: RefCell::default(),
            tasks: RefCell::default(),
            supervising: Cell::new(false),
            spawner: RefCell::new(Spawner::new()),
        }
    }

    pub fn started_engine(&self) -> bool {
        self.spawner.borrow().starting()
    }

    pub fn ipc_endpoint(&self) -> Option<(u16, std::path::PathBuf)> {
        self.config.as_ref().ok().map(|c| (self.port.get().unwrap_or(c.port), c.data_dir.clone()))
    }

    pub fn config(&self) -> Option<&Config> {
        self.config.as_ref().ok()
    }

    pub async fn stop(&self) -> Result<(), String> {
        let Some(rpc) = self.rpc.borrow().clone() else {
            return Err("offline".into());
        };
        match rpc.call("StopEngine", json!({})).await {
            Ok(_) => Ok(()),
            Err(error) if error == "closed" => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn current(&self) -> Option<Rpc> {
        self.rpc.borrow().clone()
    }

    pub fn data_dir(&self) -> Option<std::path::PathBuf> {
        self.config.as_ref().ok().map(|c| c.data_dir.clone())
    }

    pub fn spawn(&self, work: impl std::future::Future<Output = ()> + 'static) {
        if let Some(tasks) = &*self.tasks.borrow() {
            tasks.spawn(work);
        }
    }

    pub fn on_connect(&self, listener: impl Fn(&Rpc) + 'static) {
        let listener: Listener = Rc::new(listener);
        self.listeners.borrow_mut().push(listener.clone());
        let current = self.rpc.borrow().clone();
        if let Some(rpc) = current {
            listener(&rpc);
        }
    }

    pub fn on_unreachable(&self, listener: impl Fn() + 'static) {
        self.unreachable_listeners.borrow_mut().push(Rc::new(listener));
    }

    /// Told `Some(port)` once another program has kept the engine's port for a while, and
    /// `None` once it lets go. A listener added late hears the current state.
    pub fn on_port_taken(&self, listener: impl Fn(Option<u16>) + 'static) {
        let listener: TakenListener = Rc::new(listener);
        self.taken_listeners.borrow_mut().push(listener.clone());
        if self.taken.get() {
            listener(self.config.as_ref().ok().map(|c| c.port));
        }
    }

    fn port_answered(&self, by_another: bool, port: u16) {
        self.taken_since.set(if by_another { self.taken_since.get().or_else(|| Some(Instant::now())) } else { None });
        let taken = is_taken(self.taken_since.get().map(|since| since.elapsed()));
        if self.taken.replace(taken) == taken {
            return;
        }
        if taken {
            eprintln!("zeronium-zgx: engine: another program is using port {port}; the engine can't serve this window until it quits");
        }
        let listeners = self.taken_listeners.borrow().clone();
        for listener in listeners {
            contain(|| listener(taken.then_some(port)));
        }
    }

    /// Dials the engine, or one from before the default port changed that still holds this
    /// data dir (the app was replaced while it ran). Its token is this data dir's alone, so
    /// another program on the old port is never taken for it.
    async fn dial(&self, config: &Config, token: Option<String>) -> Result<Rpc, DialError> {
        let dialled = rpc::connect(config.port, token.clone()).await;
        if let (Err(DialError::Refused), Some(old)) = (&dialled, config.old_port)
            && zeronium_launch::data_dir_held(&config.data_dir)
            && let Ok(rpc) = rpc::connect(old, token).await
        {
            eprintln!("zeronium-zgx: engine: an older one still serves port {old}; using it until it restarts");
            self.port.set(Some(old));
            return Ok(rpc);
        }
        if dialled.is_ok() {
            self.port.set(Some(config.port));
        }
        dialled
    }

    pub fn unreachable(&self) -> bool {
        says_unreachable(self.config.is_err(), self.answered.get(), self.can_come(), self.down_since.get().elapsed())
    }

    pub fn can_start(&self) -> bool {
        self.config.as_ref().is_ok_and(|config| config.startable().is_some())
    }

    /// Whether waiting for the engine makes sense: it can be started, and its port is free.
    fn can_come(&self) -> bool {
        self.can_start() && !self.taken.get()
    }

    /// Connected to an engine from before the default port changed: it moves once restarted.
    pub fn on_old_port(&self) -> bool {
        self.config.as_ref().is_ok_and(|c| c.old_port.is_some() && c.old_port == self.port.get())
    }

    pub async fn connection(&self, wait: Duration) -> Option<Rpc> {
        let until = Instant::now() + wait;
        loop {
            if let Some(rpc) = self.rpc.borrow().clone().filter(|rpc| !rpc.is_closed()) {
                return Some(rpc);
            }
            if self.config.is_err() || Instant::now() >= until {
                return None;
            }
            zgx::timer::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn connection_for_call(&self) -> Option<Rpc> {
        let until = Instant::now() + CONNECT_WAIT;
        loop {
            if let Some(rpc) = self.rpc.borrow().clone().filter(|rpc| !rpc.is_closed()) {
                return Some(rpc);
            }
            let waiting = keeps_waiting(self.answered.get(), self.can_come());
            if self.config.is_err() || (!waiting && Instant::now() >= until) {
                return None;
            }
            zgx::timer::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn call(&self, method: &str, params: Json) -> Result<Json, String> {
        let Some(rpc) = self.connection_for_call().await else {
            return Err("offline".into());
        };
        rpc.call(method, params).await
    }

    pub async fn call_soon(&self, method: &str, params: Json) -> Result<Json, String> {
        let Some(rpc) = self.connection(CONNECT_WAIT).await else {
            return Err("offline".into());
        };
        rpc.call(method, params).await
    }

    async fn supervise(self: Rc<Self>) {
        let _supervising = Supervising(self.clone());
        let Ok(config) = &self.config else {
            return;
        };
        let mut delay = Duration::from_millis(250);
        let mut said = None::<String>;
        let mut said_unreachable = false;
        let mut refused = None::<Option<String>>;
        loop {
            let token = rpc::read_token(&config.data_dir);
            let stale = refused.as_ref() == Some(&token);
            let mut refused_now = false;
            if !zeronium_launch::data_dir_held(&config.data_dir) {
                self.spawner.borrow_mut().start_if_due(config);
            }
            let dialled = self.dial(config, token.clone()).await;
            self.port_answered(matches!(dialled, Err(DialError::Unauthorized | DialError::Foreign(_))), config.port);
            match dialled {
                Ok(rpc) => {
                    delay = Duration::from_millis(250);
                    said = None;
                    said_unreachable = false;
                    refused = None;
                    self.answered.set(true);
                    eprintln!("zeronium-zgx: engine: connected");
                    *self.rpc.borrow_mut() = Some(rpc.clone());
                    let listeners = self.listeners.borrow().clone();
                    for listener in listeners {
                        contain(|| listener(&rpc));
                    }
                    let reason = rpc.pump().await;
                    self.rpc.borrow_mut().take();
                    self.down_since.set(Instant::now());
                    eprintln!("zeronium-zgx: engine: connection ended ({reason})");
                }
                Err(DialError::Refused) => {
                    refused = None;
                    let mut spawner = self.spawner.borrow_mut();
                    if spawner.start_if_due(config) || spawner.held() || spawner.starting() {
                        delay = Duration::from_millis(100);
                    }
                }
                Err(DialError::Unauthorized) => {
                    if stale && said.as_deref() != Some(STALE_TOKEN) {
                        eprintln!(
                            "zeronium-zgx: engine: {STALE_TOKEN} ({}): trying it again less often",
                            config.data_dir.join("ipc-token").display()
                        );
                        said = Some(STALE_TOKEN.to_string());
                    }
                    refused = Some(token);
                    refused_now = true;
                }
                Err(DialError::Foreign(error) | DialError::Other(error)) => {
                    refused = None;
                    if said.as_deref() != Some(&error) {
                        eprintln!("zeronium-zgx: engine: can't connect: {error}");
                        said = Some(error);
                    }
                }
            }
            if !said_unreachable && self.rpc.borrow().is_none() && self.unreachable() {
                said_unreachable = true;
                let listeners = self.unreachable_listeners.borrow().clone();
                for listener in listeners {
                    contain(|| listener());
                }
            }
            let waited = Instant::now();
            loop {
                zgx::timer::sleep(delay.min(TOKEN_LOOK)).await;
                let changed = refused.as_ref().is_some_and(|was| *was != rpc::read_token(&config.data_dir));
                if changed || waited.elapsed() >= delay {
                    break;
                }
            }
            delay = next_delay(delay, stale && refused_now);
        }
    }
}

const STALE_TOKEN: &str = "the engine refuses this window's token";
const TOKEN_LOOK: Duration = Duration::from_secs(3);
const STALE_TOKEN_WAIT: Duration = Duration::from_secs(60);

fn next_delay(delay: Duration, stale_token: bool) -> Duration {
    (delay * 2).min(if stale_token { STALE_TOKEN_WAIT } else { Duration::from_secs(3) })
}

fn is_taken(answered_by_another_for: Option<Duration>) -> bool {
    answered_by_another_for.is_some_and(|held| held >= TAKEN_AFTER)
}

fn keeps_waiting(answered: bool, startable: bool) -> bool {
    !answered && startable
}

fn says_unreachable(refused: bool, answered: bool, startable: bool, down_for: Duration) -> bool {
    refused || (!keeps_waiting(answered, startable) && down_for >= CONNECT_WAIT)
}

pub fn outcome(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if error == "offline" || error == "closed" || lower.contains("unreachable") {
        "offline"
    } else if lower.contains("signed out") || lower.contains("signed-in") || lower.contains("sign in") {
        "signed_out"
    } else {
        "failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(3600);

    fn run<T>(future: impl std::future::Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
                return out;
            }
        }
    }

    #[test]
    fn this_device_is_asked_for_until_the_engine_answers() {
        let asks = Cell::new(0);
        let waits = RefCell::new(Vec::new());
        let here = run(ask_until_answered(
            || {
                asks.set(asks.get() + 1);
                let answer = match asks.get() {
                    1 => Err("closed".to_owned()),
                    2 => Ok(json!({})),
                    3 => Err("timed out".to_owned()),
                    _ => Ok(json!({ "deviceId": "mac" })),
                };
                std::future::ready(answer)
            },
            || false,
            |wait| {
                waits.borrow_mut().push(wait);
                Box::pin(std::future::ready(()))
            },
        ));
        assert_eq!(here.as_deref(), Some("mac"));
        assert_eq!(asks.get(), 4);
        assert_eq!(
            *waits.borrow(),
            [250, 500, 1000].map(Duration::from_millis).to_vec()
        );

        let closed = run(ask_until_answered(
            || std::future::ready(Err("closed".to_owned())),
            || true,
            |_| Box::pin(std::future::ready(())),
        ));
        assert_eq!(closed, None);
    }

    #[test]
    fn a_token_refused_again_is_dialled_less_often() {
        let dials_in_ten_minutes = |stale: bool| {
            let (mut delay, mut at, mut dials) = (Duration::from_millis(250), Duration::ZERO, 0);
            while at < Duration::from_secs(600) {
                dials += 1;
                at += delay;
                delay = next_delay(delay, stale);
            }
            dials
        };
        assert!(dials_in_ten_minutes(false) >= 195, "an engine starting is retried as before");
        assert!(dials_in_ten_minutes(true) <= 20, "{} dials", dials_in_ten_minutes(true));
        assert_eq!(next_delay(Duration::from_secs(3), false), Duration::from_secs(3));
        assert_eq!(next_delay(Duration::from_secs(40), true), STALE_TOKEN_WAIT);
    }

    /// A server that takes `token` and answers 401 to any other, as an engine does.
    #[cfg(unix)]
    fn engine_taking(token: &'static str) -> u16 {
        use tungstenite::handshake::server::{ErrorResponse, Request, Response};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                #[allow(clippy::result_large_err)]
                let check = |request: &Request, response: Response| {
                    let sent = request.headers().get("authorization").and_then(|v| v.to_str().ok());
                    if sent == Some(format!("Bearer {token}").as_str()) {
                        return Ok(response);
                    }
                    let mut refused = ErrorResponse::new(None);
                    *refused.status_mut() = tungstenite::http::StatusCode::UNAUTHORIZED;
                    Err(refused)
                };
                if let Ok(mut socket) = tungstenite::accept_hdr(stream.unwrap(), check) {
                    std::thread::spawn(move || while socket.read().is_ok() {});
                }
            }
        });
        port
    }

    #[cfg(unix)]
    #[test]
    fn an_older_engine_is_found_on_the_old_port_and_never_another_app_s() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (ours, zeron) = (engine_taking("ours"), engine_taking("zeron's"));
        let dir = tempfile::tempdir().unwrap();
        let dial = |port: u16, old: u16| {
            let engine = Engine::with(Ok(Config::dialled_at(port, Some(old), dir.path().to_path_buf())));
            let config = engine.config().unwrap().clone();
            let dialled = run(engine.dial(&config, Some("ours".into())));
            (dialled.map(|_| engine.ipc_endpoint().unwrap().0), engine.on_old_port())
        };

        assert!(matches!(dial(free, ours), (Err(DialError::Refused), false)), "nobody holds the data dir: start one");
        let lock = std::fs::File::create(dir.path().join("engine.lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(matches!(dial(free, ours), (Ok(port), true) if port == ours), "the older engine answers");
        assert!(matches!(dial(free, zeron), (Err(DialError::Refused), false)), "Zeron's engine isn't ours");
        assert!(matches!(dial(ours, zeron), (Ok(port), false) if port == ours), "the new port comes first");
        assert!(matches!(dial(zeron, ours), (Err(DialError::Unauthorized), false)), "another app has our port");
    }

    #[test]
    fn a_window_stops_waiting_while_its_port_is_taken_and_hears_when_it_isn_t() {
        let engine = Engine::with(Ok(Config::dialled_at(1, None, std::path::PathBuf::from("/nowhere"))));
        let heard = Rc::new(RefCell::new(Vec::new()));
        let said = heard.clone();
        engine.on_port_taken(move |port| said.borrow_mut().push(port));
        engine.port_answered(true, 1);
        assert!(heard.borrow().is_empty(), "not at first");
        engine.taken_since.set(Instant::now().checked_sub(TAKEN_AFTER));
        engine.port_answered(true, 1);
        engine.port_answered(true, 1);
        assert_eq!(*heard.borrow(), [Some(1)], "said once");
        assert!(!engine.can_come());
        engine.port_answered(false, 1);
        assert_eq!(*heard.borrow(), [Some(1), None]);
    }

    #[test]
    fn a_port_is_taken_only_once_another_program_keeps_it() {
        assert!(!is_taken(None));
        assert!(!is_taken(Some(Duration::from_secs(1))), "an engine starting refuses the old token");
        assert!(is_taken(Some(TAKEN_AFTER)));
    }

    #[test]
    fn a_launch_keeps_waiting_for_an_engine_it_can_start() {
        assert!(keeps_waiting(false, true));
        assert!(!says_unreachable(false, false, true, LONG));
    }

    #[test]
    fn nothing_waits_for_an_engine_that_can_t_come() {
        assert!(!keeps_waiting(false, false));
        assert!(!says_unreachable(false, false, false, Duration::ZERO));
        assert!(says_unreachable(false, false, false, CONNECT_WAIT));
        assert!(says_unreachable(true, false, true, Duration::ZERO));
    }

    #[test]
    fn losing_an_engine_that_answered_is_said_after_a_while() {
        assert!(!keeps_waiting(true, true));
        assert!(!says_unreachable(false, true, true, Duration::from_secs(1)));
        assert!(says_unreachable(false, true, true, CONNECT_WAIT));
    }
}
