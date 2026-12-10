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

    /// Signal 0 to a positive pid: only asks whether it exists.
    fn alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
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
        let mut leader: Child = Command::new("sh")
            .args(["-c", "sleep 300 & echo $!; wait"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(leader.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        // The control is another group made by this test.
        let mut other = Command::new("sleep")
            .arg("300")
            .process_group(0)
            .spawn()
            .unwrap();
        assert!(alive(grandchild) && alive(other.id()));

        let sent = signal_group(leader.id(), KILL);
        // Bounded: the leader must be gone soon, whatever the implementation does.
        let end = Instant::now() + Duration::from_secs(5);
        let mut leader_stopped = false;
        while Instant::now() < end {
            if leader.try_wait().unwrap().is_some() {
                leader_stopped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let grandchild_stopped = leader_stopped && gone_within(grandchild, Duration::from_secs(5));
        let other_alive = alive(other.id());
        // Clean up only what this test started.
        let _ = leader.kill();
        let _ = leader.wait();
        let _ = Command::new("kill")
            .args(["-KILL", &grandchild.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = other.kill();
        let _ = other.wait();

        assert_eq!(sent, Ok(()));
        assert!(leader_stopped, "the leader of the group must stop");
        assert!(grandchild_stopped, "the child of the child must stop");
        assert!(other_alive, "a process of another group must keep running");
    }
}
