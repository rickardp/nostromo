//! `rustc_wrapper`: nostromo runs any other rustc wrapper after its own hook, without knowing what
//! it does. Scripts stand in for the wrapper and the compiler.

mod common;
use common::*;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("nostromo-chain-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("with space")).unwrap();
        Dir(d.canonicalize().unwrap())
    }

    fn script(&self, name: &str, body: &str) -> PathBuf {
        let p = self.0.join(name);
        script(&p, body);
        p
    }

    /// `nostromo <rustc> <args>` with `rustc_wrapper = wrapper`.
    fn wrap(&self, wrapper: &str, rustc: &Path) -> Command {
        std::fs::write(self.0.join("config.toml"), format!("rustc_wrapper = {wrapper:?}\n")).unwrap();
        let mut c = Command::new(nostromo());
        c.arg(rustc).env("NOSTROMO_CONFIG", self.0.join("config.toml")).env("NOSTROMO_STORE", self.0.join("store"));
        for v in ["NOSTROMO_DEBUG", "NOSTROMO_DISABLE", "NOSTROMO_ACTIVE", "NOSTROMO_CHAINED"] {
            c.env_remove(v);
        }
        c
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn script(p: &Path, body: &str) {
    std::fs::write(p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

const RUSTC: &str = "echo rustc \"$@\"";
const PASS: &str = "echo wrapper; exec \"$@\"";

#[test]
fn passes_everything_through_unchanged() {
    let d = Dir::new("pass");
    let rustc = d.script("rustc", "exit 99");
    let w = d.script("with space/w", "printf '<%s>' \"$@\"; cat; echo diagnostic >&2; exit 42");
    let raw = OsStr::from_bytes(b"caf\xe9");
    let mut c = d.wrap(w.to_str().unwrap(), &rustc);
    c.args(["--crate-name", "a b", "", "*"]).arg(raw).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"stdin").unwrap();
    let o = child.wait_with_output().unwrap();

    let mut want = format!("<{}><--crate-name><a b><><*><", rustc.display()).into_bytes();
    want.extend_from_slice(b"caf\xe9>stdin");
    assert_eq!(o.stdout, want);
    assert_eq!(o.stderr, b"diagnostic\n");
    // The wrapper's failure is final: rustc is not tried again behind it.
    assert_eq!(o.status.code(), Some(42));

    let w = d.script("killed", "kill -TERM $$");
    assert_eq!(d.wrap(w.to_str().unwrap(), &rustc).output().unwrap().status.signal(), Some(libc::SIGTERM));
}

#[test]
fn runs_by_name_and_when_nostromo_is_disabled() {
    let d = Dir::new("name");
    let rustc = d.script("rustc", RUSTC);
    d.script("chained-w", PASS);
    let path = format!("{}:{}", d.0.display(), std::env::var("PATH").unwrap());
    assert_eq!(out(&d.wrap("chained-w", &rustc).arg("-vV").env("PATH", &path).output().unwrap()), "wrapper\nrustc -vV\n");
    let o = d.wrap("chained-w", &rustc).arg("-vV").env("PATH", &path).env("NOSTROMO_DISABLE", "1").output().unwrap();
    assert_eq!(out(&o), "wrapper\nrustc -vV\n");
    // Nostromo's own nested helper runs stay free of any wrapper.
    let o = d.wrap("chained-w", &rustc).arg("-vV").env("PATH", &path).env("NOSTROMO_ACTIVE", "1").output().unwrap();
    assert_eq!(out(&o), "rustc -vV\n");
}

#[test]
fn unusable_wrapper_falls_back_to_rustc_silently() {
    let d = Dir::new("broken");
    let rustc = d.script("rustc", RUSTC);
    let plain = d.0.join("not-executable");
    std::fs::write(&plain, "x").unwrap();
    for w in ["/nonexistent/wrapper", "no-such-wrapper-on-path", plain.to_str().unwrap(), d.0.to_str().unwrap(), "relative/path", ""] {
        let o = d.wrap(w, &rustc).arg("-vV").output().unwrap();
        assert!(o.status.success(), "{w}");
        assert_eq!((out(&o).as_str(), o.stderr.as_slice()), ("rustc -vV\n", &b""[..]), "{w}");
    }
    let o = d.wrap("/nonexistent/wrapper", &rustc).arg("-vV").env("NOSTROMO_DEBUG", "1").output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("cannot run rustc_wrapper /nonexistent/wrapper"));
}

#[test]
fn loops_end_in_rustc() {
    let d = Dir::new("loop");
    let rustc = d.script("rustc", RUSTC);
    assert_eq!(out(&d.wrap(nostromo().to_str().unwrap(), &rustc).arg("-vV").output().unwrap()), "rustc -vV\n");
    // Through another wrapper, both by exec and as a child process.
    for call in ["exec", ""] {
        let w = d.script("back", &format!("echo wrapper; {call} '{}' \"$@\"", nostromo().display()));
        assert_eq!(out(&d.wrap(w.to_str().unwrap(), &rustc).arg("-vV").output().unwrap()), "wrapper\nrustc -vV\n");
    }
}

/// Real cargo: `init` takes over the wrapper Cargo had, seeding and tracking keep working beside
/// it, and `--uninstall` gives it back.
#[test]
fn init_adopts_existing_wrapper() {
    let h = Home::new("chain");
    let st = h.store();
    let (wt1, wt2) = (worktree("c1"), worktree("c2"));
    let log = h.home.join("wrapper.log");
    let w = h.home.join("other-wrapper");
    script(&w, &format!("echo \"$@\" >> '{}'\nexec \"$@\"", log.display()));
    let cargo_cfg = h.home.join(".cargo/config.toml");
    let user = format!("[build]\nrustc-wrapper = \"{}\" # mine\njobs = 2\n", w.display());
    std::fs::write(&cargo_cfg, &user).unwrap();
    let before = std::fs::read_to_string(h.config_path()).unwrap();
    let init = ["init", "--store", h.store.to_str().unwrap(), "--allow-no-cow"];
    let init = if nostromo::util::cow_available(&lab()).unwrap() { &init[..3] } else { &init[..] };

    for _ in 0..2 {
        run_ok(h.nostromo(init));
        let cfg = std::fs::read_to_string(h.config_path()).unwrap();
        assert_eq!(cfg.matches(&format!("rustc_wrapper = \"{}\"", w.display())).count(), 1, "{cfg}");
    }
    assert!(out(&h.nostromo(&["doctor"]).output().unwrap()).contains("other-wrapper (runs after nostromo)"));

    run_ok(h.cargo(&wt1, &["build", "--offline"]));
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("--crate-name ___") && calls.contains("--crate-name app"), "probe and compiles: {calls}");
    let bd = |wt: &Path| st.records().into_iter().find(|r| r.workspace_root.as_deref() == Some(wt)).unwrap();
    assert!(nostromo::store::used_path(&bd(&wt1).build_dir).exists());
    run_ok(h.cargo(&wt2, &["build", "--offline"]));
    let cow = nostromo::util::cow_available(&st.root).unwrap();
    assert_eq!(bd(&wt2).seeded_from, cow.then(|| bd(&wt1).build_dir));

    // A choice made in nostromo's config wins over the line Cargo had.
    let chosen = std::fs::read_to_string(h.config_path()).unwrap().replace("other-wrapper", "missing-wrapper");
    std::fs::write(h.config_path(), &chosen).unwrap();
    run_ok(h.nostromo(init));
    assert_eq!(std::fs::read_to_string(h.config_path()).unwrap(), chosen);
    assert!(out(&h.nostromo(&["doctor"]).output().unwrap()).contains("missing-wrapper not found or not executable"));
    std::fs::write(h.config_path(), chosen.replace("missing-wrapper", "other-wrapper")).unwrap();

    run_ok(h.nostromo(&["init", "--uninstall"]));
    assert_eq!(std::fs::read_to_string(&cargo_cfg).unwrap(), user);
    if cow {
        assert_eq!(std::fs::read_to_string(h.config_path()).unwrap(), before);
    }
}
