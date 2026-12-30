//! The compositor under test: starting one, asking it things over IPC, waiting for a state.

use super::*;

pub struct Uwc {
    pub child: Child,
    pub dir: PathBuf,
    pub display: String,
    pub ipc: UnixStream,
    pub reader: BufReader<UnixStream>,
    /// A test that makes uwc panic on purpose sets this.
    pub allow_panics: bool,
}

impl Uwc {
    pub fn start(name: &str, config: Option<&str>) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        Uwc::start_with_state(name, config, &dir.join("state"))
    }

    /// With the session file under `state` (it outlives this compositor).
    pub fn start_with_state(name: &str, config: Option<&str>, state: &std::path::Path) -> Uwc {
        Uwc::start_full(name, config, state, "1000x600")
    }

    /// Several virtual outputs: `screens` is a `--headless` size list.
    pub fn start_screens(name: &str, screens: &str) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        Uwc::start_full(name, None, &dir.join("state"), screens)
    }

    pub fn start_full(name: &str, config: Option<&str>, state: &std::path::Path, screens: &str) -> Uwc {
        Uwc::start_full_env(name, config, state, screens, &[])
    }

    /// Like `start`, with extra environment variables for the compositor (one called "-s" is what it starts).
    pub fn start_env(name: &str, config: Option<&str>, env: &[(&str, &str)]) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        Uwc::start_full_env(name, config, &dir.join("state"), "1000x600", env)
    }

    pub fn start_full_env(
        name: &str,
        config: Option<&str>,
        state: &std::path::Path,
        screens: &str,
        env: &[(&str, &str)],
    ) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // (With no more open files than a session has.)
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "ulimit -Sn 1024; exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_uwc"), "--headless"])
            .arg(screens)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("XDG_STATE_HOME", state)
            .env("UWC_DEBUG_PANIC", "1")
            .env("UWC_DEBUG_INPUT", "1")
            .envs(env.iter().copied())
            .stdout(Stdio::from(std::fs::File::create(dir.join("uwc.log")).unwrap()))
            .stderr(Stdio::from(std::fs::OpenOptions::new().append(true).open(dir.join("uwc.log")).unwrap()));
        if let Some((_, script)) = env.iter().find(|e| e.0 == "-s") {
            cmd.env_remove("-s").args(["-s", script]);
        }
        if let Some(c) = config {
            let f = dir.join("config.kdl");
            std::fs::write(&f, c).unwrap();
            cmd.arg("-c").arg(f);
        } else if env.iter().any(|e| e.0 == "XDG_CONFIG_HOME") {
            // (The one that is there.)
            cmd.env_remove("UWC_CONFIG");
        } else {
            cmd.env("UWC_CONFIG", dir.join("none.kdl"));
        }
        let child = cmd.spawn().expect("spawn uwc");
        // The sockets appear once the compositor is up.
        let start = Instant::now();
        let (display, ipc_path) = loop {
            let found = std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_prefix("uwc-").and_then(|r| r.strip_suffix(".sock")).map(|d| (d.to_string(), e.path()))
            });
            if let Some(f) = found {
                break f;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "uwc did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        let ipc = loop {
            match UnixStream::connect(&ipc_path) {
                Ok(s) => break s,
                Err(_) => {
                    assert!(start.elapsed() < Duration::from_secs(10), "ipc not accepting");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        };
        ipc.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let reader = BufReader::new(ipc.try_clone().unwrap());
        Uwc { child, dir, display, ipc, reader, allow_panics: false }
    }

    pub fn connect(&self) -> Client {
        Client::new(&self.dir, &self.display)
    }

    pub fn line(&mut self) -> Value {
        let mut l = String::new();
        self.reader.read_line(&mut l).expect("ipc read");
        serde_json::from_str(&l).unwrap_or_else(|e| panic!("bad json {l:?}: {e}"))
    }

    pub fn cmd(&mut self, c: &str) -> Value {
        writeln!(self.ipc, "{c}").unwrap();
        self.line()
    }

    pub fn ok(&mut self, c: &str) {
        let r = self.cmd(c);
        assert_eq!(r, serde_json::json!({"ok": true}), "{c}");
    }

    pub fn state(&mut self) -> Value {
        self.cmd("state")
    }

    /// Poll the state until `f` accepts it (clients and the compositor run asynchronously).
    pub fn wait(&mut self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let s = self.state();
            if f(&s) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for {what}: {s:#}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Uwc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // A panic uwc survived would otherwise go unnoticed: every test checks the log for one.
        let log = std::fs::read_to_string(self.dir.join("uwc.log")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&self.dir);
        if !self.allow_panics && !std::thread::panicking() && log.contains("panic:") {
            let first = log.lines().find(|l| l.contains("panic:")).unwrap_or_default();
            panic!("uwc panicked during the test (and survived it): {first}");
        }
    }
}

pub fn win<'a>(s: &'a Value, title: &str) -> &'a Value {
    s["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == title)
        .unwrap_or_else(|| panic!("no window {title}: {s:#}"))
}

pub fn num(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

/// A window's (x, y, width, height) over IPC.
pub fn rect4(s: &Value, title: &str) -> (i64, i64, i64, i64) {
    let w = win(s, title);
    let n = |k: &str| w[k].as_i64().unwrap();
    (n("x"), n("y"), n("width"), n("height"))
}

/// Let the open and move animations settle: hit-testing follows what is drawn.
pub fn settle(uwc: &mut Uwc) {
    for _ in 0..200 {
        if uwc.state()["monitors"][0]["animating"] == false {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("animations did not settle");
}

/// Each monitor's name, place and size.
pub fn places(s: &Value) -> Vec<(String, i64, i64, i64, i64)> {
    let n = |v: &Value| v.as_i64().unwrap();
    s["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["name"].as_str().unwrap().into(), n(&m["x"]), n(&m["y"]), n(&m["width"]), n(&m["height"])))
        .collect()
}

pub fn cursor(s: &Value) -> (f64, f64) {
    (num(&s["cursor"]["x"]), num(&s["cursor"]["y"]))
}

// evdev codes
pub const K_ESC: u32 = 1;
pub const K_TAB: u32 = 15;
pub const K_SHIFT: u32 = 42;
pub const K_ALT: u32 = 56;
pub const K_LEFT: u32 = 105;
pub const K_W: u32 = 17;
pub const K_R: u32 = 19;
pub const K_A: u32 = 30;
pub const K_H: u32 = 35;
pub const K_L: u32 = 38;
pub const K_SLASH: u32 = 53;
pub const K_MUTE: u32 = 113;
pub const K_SUPER: u32 = 125;
pub const K_CAPS: u32 = 58;
pub const K_NUM: u32 = 69;

impl Uwc {
    /// Tell it to stop, and wait until it has.
    pub fn quit(&mut self) {
        self.ok("quit");
        let start = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5), "did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn tap(&mut self, code: u32) {
        self.ok(&format!("key down {code}"));
        self.ok(&format!("key up {code}"));
    }

    pub fn view_x(&mut self) -> f64 {
        self.state()["monitors"][0]["viewport"]["x"].as_f64().unwrap()
    }

    /// The tags in view, 1 to 9.
    pub fn viewed(&mut self) -> Vec<u64> {
        let s = self.state();
        let tags = s["monitors"][0]["tags"].as_array().unwrap();
        tags.iter().filter(|t| t["active"] == true).map(|t| t["n"].as_u64().unwrap()).collect()
    }
}
