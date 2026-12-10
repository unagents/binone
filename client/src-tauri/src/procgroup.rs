//! Signals to the process group of a child the client started. The target is named to kill(2)
//! directly, never to an external `kill` command, so the target does not depend on the OS.

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[derive(Debug, PartialEq, Eq)]
pub enum GroupError {
    /// The pid is below 2 or does not fit in an i32. Nothing was sent.
    Refused(u32),
    /// There is no such group (ESRCH).
    NoSuchGroup,
    /// Any other failure, with its errno.
    Failed(i32),
}

// The same numbers on macOS and Linux.
/// Signal 0: only asks whether the group exists. Only the tests use it.
#[cfg(test)]
pub const CHECK: i32 = 0;
pub const TERM: i32 = 15;
pub const KILL: i32 = 9;

const ESRCH: i32 = 3;

/// Pure check; sends nothing. Returns the pid before it is negated. 0 would be kill(0) (our own
/// group) and 1 would be kill(-1) (every process of the user), so both are refused.
pub fn group_target(leader: u32) -> Result<i32, GroupError> {
    match i32::try_from(leader) {
        Ok(pid) if pid >= 2 => Ok(pid),
        _ => Err(GroupError::Refused(leader)),
    }
}

/// Signals every process of the group led by `leader` (the child was started as the leader of its
/// own group). kill(2) is called directly, only after `group_target` accepted the pid.
pub fn signal_group(leader: u32, sig: i32) -> Result<(), GroupError> {
    let pid = group_target(leader)?;
    // SAFETY: kill(2) only sends a signal; pid >= 2, so -pid names exactly one process group.
    if unsafe { kill(-pid, sig) } == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(ESRCH) => Err(GroupError::NoSuchGroup),
        errno => Err(GroupError::Failed(errno.unwrap_or(-1))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    /// Whether the process exists and is not a zombie. A zombie answers kill -0 but is already
    /// dead, and an orphan that nobody reaps stays a zombie; the same check as update.rs.
    fn alive(pid: u32) -> bool {
        let shown = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&shown.stdout).trim().to_owned();
        !stat.is_empty() && !stat.starts_with('Z')
    }

    /// Stops, on drop (also while panicking), only the processes this test started: its own
    /// children and the pids it registered. Every pid is positive; no group is signalled.
    struct Reap {
        children: Vec<Child>,
        pids: Vec<u32>,
    }

    impl Drop for Reap {
        fn drop(&mut self) {
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
            for pid in &self.pids {
                if *pid >= 2 {
                    let _ = Command::new("kill")
                        .args(["-KILL", &pid.to_string()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
        }
    }

    fn gone_within(pid: u32, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        !alive(pid)
    }

    #[test]
    fn a_zombie_is_not_alive() {
        let mut reap = Reap {
            children: Vec::new(),
            pids: Vec::new(),
        };
        let child = Command::new("sleep").arg("300").spawn().unwrap();
        let pid = child.id();
        reap.children.push(child);
        assert!(alive(pid));
        // Stopped but not waited for: it stays a zombie, and kill -0 would still answer.
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
        assert!(gone_within(pid, Duration::from_secs(5)));
    }

    #[test]
    fn group_target_refuses_what_would_name_every_process() {
        assert_eq!(group_target(0), Err(GroupError::Refused(0)));
        assert_eq!(group_target(1), Err(GroupError::Refused(1)));
        assert_eq!(group_target(2), Ok(2));
        assert_eq!(group_target(i32::MAX as u32), Ok(i32::MAX));
        assert_eq!(
            group_target(i32::MAX as u32 + 1),
            Err(GroupError::Refused(i32::MAX as u32 + 1))
        );
        assert_eq!(group_target(u32::MAX), Err(GroupError::Refused(u32::MAX)));
    }

    #[test]
    fn a_group_that_is_gone_is_a_failure() {
        let mut child = Command::new("sh")
            .args(["-c", "true"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        // Signal 0 only: nothing is delivered even if the pid were reused.
        assert_eq!(signal_group(pid, CHECK), Err(GroupError::NoSuchGroup));
    }

    #[test]
    fn a_signal_reaches_only_the_group_of_the_child() {
        let mut reap = Reap {
            children: Vec::new(),
            pids: Vec::new(),
        };
        let mut leader: Child = Command::new("sh")
            .args(["-c", "sleep 300 & echo $!; wait"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let leader_out = leader.stdout.take().unwrap();
        let leader_pid = leader.id();
        reap.children.push(leader);
        let mut line = String::new();
        BufReader::new(leader_out).read_line(&mut line).unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        reap.pids.push(grandchild);
        // The control is another group made by this test.
        let other = Command::new("sleep")
            .arg("300")
            .process_group(0)
            .spawn()
            .unwrap();
        let other_pid = other.id();
        reap.children.push(other);
        assert!(alive(grandchild) && alive(other_pid));

        let sent = signal_group(leader_pid, KILL);
        // Bounded: the leader must be gone soon, whatever the implementation does.
        let end = Instant::now() + Duration::from_secs(5);
        let mut leader_stopped = false;
        while Instant::now() < end {
            if reap.children[0].try_wait().unwrap().is_some() {
                leader_stopped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let grandchild_stopped = leader_stopped && gone_within(grandchild, Duration::from_secs(5));
        let other_alive = alive(other_pid);

        assert_eq!(sent, Ok(()));
        assert!(leader_stopped, "the leader of the group must stop");
        assert!(grandchild_stopped, "the child of the child must stop");
        assert!(other_alive, "a process of another group must keep running");
    }
}
