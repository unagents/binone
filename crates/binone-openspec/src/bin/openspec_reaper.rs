//! Sidecar: `openspec-reaper -- <program> <args...>`.
//!
//! Runs the program in its own process group and keeps binone's pipe on stdin.
//! When that pipe closes (binone stopped it, dropped it, or was killed with SIGKILL)
//! or on SIGTERM, it TERMs the program's whole group, then KILLs it after 2 s.
//! When the program exits, whatever it left in the group is KILLed. This is what keeps
//! grandchildren from outliving binone.
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};

static PGID: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_alarm(_: libc::c_int) {
    let g = PGID.load(Ordering::SeqCst);
    unsafe {
        if g > 0 {
            libc::killpg(g, libc::SIGKILL);
        }
        libc::_exit(1);
    }
}

extern "C" fn on_term(_: libc::c_int) {
    let g = PGID.load(Ordering::SeqCst);
    unsafe {
        if g > 0 {
            libc::killpg(g, libc::SIGTERM);
        }
        libc::alarm(2);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--") {
        eprintln!("usage: openspec-reaper -- <program> [args...]");
        std::process::exit(2);
    }
    let Some(program) = args.next() else {
        std::process::exit(2)
    };

    unsafe {
        libc::signal(libc::SIGALRM, on_alarm as *const () as usize);
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
    }

    let mut cmd = Command::new(&program);
    cmd.args(args).stdin(Stdio::null()).process_group(0);
    #[cfg(target_os = "linux")]
    // SAFETY: only prctl between fork and exec. If the reaper itself is killed, the program leader dies too.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("openspec-reaper: cannot start {program}: {e}");
            std::process::exit(127);
        }
    };
    PGID.store(child.id() as i32, Ordering::SeqCst);

    std::thread::spawn(|| {
        let _ = std::io::stdin().lock().read_to_end(&mut Vec::new());
        on_term(0); // binone's end of the pipe is gone
    });

    let status = child.wait();
    unsafe { libc::killpg(PGID.load(Ordering::SeqCst), libc::SIGKILL) };
    let code = match status {
        Ok(s) => s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0)),
        Err(_) => 1,
    };
    std::process::exit(code);
}
