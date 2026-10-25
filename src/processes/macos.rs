use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem::{self, MaybeUninit};
use std::time::{Duration, Instant};

use super::ProcInfo;
use crate::MainResult;

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

type CpuHistory = HashMap<(u32, String), CpuSample>;

struct CpuSample {
    time: Instant,
    nanos: u64,
    percent: f32,
}

thread_local! {
    static CPU: RefCell<CpuHistory> = RefCell::new(HashMap::new());
}

pub fn snapshot() -> MainResult<Vec<ProcInfo>> {
    let pids = pids()?;
    let mut table = Vec::new();
    CPU.with_borrow_mut(|history| {
        let mut seen = HashSet::new();
        for pid in pids {
            if let Some((mut process, nanos)) = process(pid) {
                let key = (process.pid, process.started.clone());
                seen.insert(key.clone());
                process.cpu_percent = cpu_percent(history, key, nanos, Instant::now());
                table.push(process);
            }
        }
        history.retain(|key, _| seen.contains(key));
    });
    Ok(table)
}

fn pids() -> MainResult<Vec<i32>> {
    // libproc returns a PID count, whereas the buffer size is in bytes.
    let mut capacity = 1024;
    loop {
        let mut values = vec![0i32; capacity];
        let bytes = i32::try_from(values.len() * mem::size_of::<i32>())?;
        // SAFETY: values is writable for exactly bytes bytes.
        let count = unsafe { libc::proc_listallpids(values.as_mut_ptr().cast(), bytes) };
        if count < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if (count as usize) < capacity {
            values.truncate(count as usize);
            return Ok(values);
        }
        capacity *= 2;
    }
}

fn info<T>(pid: i32, flavor: i32) -> Option<T> {
    let mut value = MaybeUninit::<T>::uninit();
    let size = mem::size_of::<T>() as i32;
    // SAFETY: libproc writes at most size bytes; only exact-size results are read.
    let read = unsafe { libc::proc_pidinfo(pid, flavor, 0, value.as_mut_ptr().cast(), size) };
    if read != size {
        return None;
    }
    // SAFETY: callers use the matching libproc C structure for each flavor.
    Some(unsafe { value.assume_init() })
}

fn process(pid: i32) -> Option<(ProcInfo, u64)> {
    if pid <= 0 {
        return None;
    }
    let bsd: libc::proc_bsdinfo = info(pid, libc::PROC_PIDTBSDINFO)?;
    let mut process = ProcInfo {
        pid: bsd.pbi_pid,
        ppid: bsd.pbi_ppid,
        pgid: bsd.pbi_pgid,
        cpu_percent: 0.0,
        rss_kb: 0,
        started: started(bsd.pbi_start_tvsec)?,
        command: command(pid, &bsd),
    };
    let mut nanos = 0;
    if let Some(task) = info::<libc::proc_taskinfo>(pid, libc::PROC_PIDTASKINFO) {
        process.rss_kb = task.pti_resident_size / 1024;
        nanos = cpu_nanos(task.pti_total_user.saturating_add(task.pti_total_system));
    }
    // A PID may disappear and be reused while its separate fields are read.
    let current: libc::proc_bsdinfo = info(pid, libc::PROC_PIDTBSDINFO)?;
    if current.pbi_start_tvsec != bsd.pbi_start_tvsec
        || current.pbi_start_tvusec != bsd.pbi_start_tvusec
    {
        return None;
    }
    Some((process, nanos))
}

fn started(seconds: u64) -> Option<String> {
    let seconds = seconds as libc::time_t;
    let mut local = MaybeUninit::<libc::tm>::uninit();
    let mut text = [0u8; 64];
    // SAFETY: local is writable; localtime_r initializes it on success.
    if unsafe { libc::localtime_r(&seconds, local.as_mut_ptr()) }.is_null() {
        return None;
    }
    // SAFETY: localtime_r succeeded; text has the supplied capacity and the
    // format is NUL-terminated. Keep persisted ps identities compatible.
    let length = unsafe {
        libc::strftime(
            text.as_mut_ptr().cast(),
            text.len(),
            c"%a %b %e %T %Y".as_ptr(),
            local.as_ptr(),
        )
    };
    if length == 0 {
        return None;
    }
    let fields: Vec<&str> = std::str::from_utf8(&text[..length])
        .ok()?
        .split_whitespace()
        .collect();
    Some(fields.join(" "))
}

fn cpu_nanos(ticks: u64) -> u64 {
    let mut timebase = Timebase { numer: 0, denom: 0 };
    // SAFETY: timebase is a writable instance of the required C structure.
    let result = unsafe { mach_timebase_info(&mut timebase) };
    if result != 0 || timebase.denom == 0 {
        return 0;
    }
    (u128::from(ticks) * u128::from(timebase.numer) / u128::from(timebase.denom)) as u64
}

fn command(pid: i32, bsd: &libc::proc_bsdinfo) -> String {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: path is a writable byte buffer of the supplied length.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if length > 0 {
        return bytes_text(&path);
    }
    let mut name = Vec::new();
    for byte in bsd.pbi_comm {
        name.push(byte as u8);
    }
    bytes_text(&name)
}

fn bytes_text(bytes: &[u8]) -> String {
    let mut length = 0;
    for byte in bytes {
        if *byte == 0 {
            break;
        }
        length += 1;
    }
    String::from_utf8_lossy(&bytes[..length]).into_owned()
}

fn cpu_percent(history: &mut CpuHistory, key: (u32, String), nanos: u64, now: Instant) -> f32 {
    let sample = history.entry(key).or_insert(CpuSample {
        time: now,
        nanos,
        percent: 0.0,
    });
    let elapsed = now.duration_since(sample.time);
    // Discovery also snapshots every 100ms. Keep a meaningful CPU window and
    // reuse its result so discovery cannot consume the resource sample's delta.
    if elapsed >= Duration::from_secs(1) {
        sample.percent =
            nanos.saturating_sub(sample.nanos) as f32 / elapsed.as_secs_f32() / 10_000_000.0;
        sample.nanos = nanos;
        sample.time = now;
    }
    sample.percent
}

#[cfg(test)]
mod tests {
    use super::{cpu_percent, snapshot};
    use crate::MainResult;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    #[test]
    fn libproc_reads_current_process_without_helpers() -> MainResult<()> {
        let table = snapshot()?;
        for process in table {
            if process.pid == std::process::id() {
                assert_eq!(process.ppid, unsafe { libc::getppid() } as u32);
                assert_eq!(process.pgid, unsafe { libc::getpgrp() } as u32);
                assert!(process.rss_kb > 0);
                assert!(process.command.starts_with('/'));
                assert_eq!(process.started.split_whitespace().count(), 5);
                return Ok(());
            }
        }
        Err("current process absent from libproc snapshot".into())
    }

    #[test]
    fn libproc_cpu_uses_elapsed_time_and_separates_reused_pids() {
        let mut history = HashMap::new();
        let now = Instant::now();
        let key = (1, "first".into());
        assert_eq!(cpu_percent(&mut history, key.clone(), 0, now), 0.0);
        assert_eq!(
            cpu_percent(
                &mut history,
                key.clone(),
                100,
                now + Duration::from_millis(100)
            ),
            0.0
        );
        assert_eq!(
            cpu_percent(
                &mut history,
                key.clone(),
                2_000_000_000,
                now + Duration::from_secs(1)
            ),
            200.0
        );
        assert_eq!(
            cpu_percent(
                &mut history,
                key,
                3_000_000_000,
                now + Duration::from_secs(3)
            ),
            50.0
        );
        assert_eq!(
            cpu_percent(&mut history, (1, "new".into()), 9_000, now),
            0.0
        );
    }
}
