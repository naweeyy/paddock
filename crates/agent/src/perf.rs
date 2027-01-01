//! What each server costs: one sample a second for the last ten minutes, and the
//! hitch warnings FXServer printed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use paddock_core::proto::{Hitch, PerfSample};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::bridge::{Bridges, now_ms};
use crate::config::ServerConfig;
use crate::runtime::Runtime;

const KEEP_SAMPLES: usize = 600;
const KEEP_HITCHES: usize = 200;
const EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Ticks {
    sum: f64,
    count: u64,
    max: f64,
}

#[derive(Default)]
struct Inner {
    samples: VecDeque<PerfSample>,
    hitches: VecDeque<Hitch>,
    ticks: Ticks,
}

#[derive(Default)]
pub struct Perf {
    inner: Mutex<Inner>,
}

impl Perf {
    /// Tick intervals measured by the bridge since its previous poll.
    pub fn add_ticks(&self, sum: f64, count: u64, max: f64) {
        if count == 0 || !sum.is_finite() || !max.is_finite() || sum < 0.0 {
            return;
        }
        let mut st = self.inner.lock().unwrap();
        st.ticks.sum += sum;
        st.ticks.count += count;
        st.ticks.max = st.ticks.max.max(max);
    }

    /// Keep the hitch a console line reports, if it is one.
    pub fn note_line(&self, ts_ms: u64, message: &str) {
        let Some((thread, ms)) = parse_hitch(message) else {
            return;
        };
        let mut st = self.inner.lock().unwrap();
        if st.hitches.len() >= KEEP_HITCHES {
            st.hitches.pop_front();
        }
        st.hitches.push_back(Hitch { ts_ms, thread, ms });
    }

    fn take_ticks(&self) -> Option<(f32, f32)> {
        let mut st = self.inner.lock().unwrap();
        let t = std::mem::take(&mut st.ticks);
        (t.count > 0).then_some(((t.sum / t.count as f64) as f32, t.max as f32))
    }

    fn push(&self, sample: PerfSample) {
        let mut st = self.inner.lock().unwrap();
        if st.samples.len() >= KEEP_SAMPLES {
            st.samples.pop_front();
        }
        st.samples.push_back(sample);
    }

    pub fn snapshot(&self) -> (Vec<PerfSample>, Vec<Hitch>) {
        let st = self.inner.lock().unwrap();
        (
            st.samples.iter().cloned().collect(),
            st.hitches.iter().cloned().collect(),
        )
    }
}

/// `server thread hitch warning: timer interval of 1331 milliseconds`, possibly
/// with FiveM color codes.
pub fn parse_hitch(message: &str) -> Option<(String, u32)> {
    const MARK: &str = " thread hitch warning: timer interval of ";
    let at = message.find(MARK)?;
    let thread = message[..at]
        .rsplit(|c: char| c.is_whitespace() || c == ']')
        .next()
        .map(|w| w.trim_start_matches(|c: char| c == '^' || c.is_ascii_digit()))
        .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric()))?
        .to_lowercase();
    let rest = &message[at + MARK.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let ms = digits.parse().ok()?;
    rest[digits.len()..]
        .trim_start()
        .starts_with("milliseconds")
        .then_some((thread, ms))
}

/// The PC's logical processors and memory.
pub fn machine() -> (u32, u64) {
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let memory = System::new()
        .map(|mut s| {
            s.refresh_memory();
            s.total_memory()
        })
        .unwrap_or(0);
    (cpus, memory)
}

/// Sample every server once a second, on a thread of its own.
pub fn start(servers: Vec<ServerConfig>, runtime: Arc<Runtime>, bridges: Arc<Bridges>) {
    std::thread::spawn(move || {
        let Ok(mut sys) = System::new() else {
            return;
        };
        let cpus = machine().0.max(1) as f32;
        loop {
            std::thread::sleep(EVERY);
            for s in &servers {
                let Some(bridge) = bridges.get(&s.id) else {
                    continue;
                };
                let ticks = bridge.perf.take_ticks().filter(|_| bridge.online());
                let pids: Vec<Pid> = runtime.pids(s).into_iter().map(Pid::from_u32).collect();
                let usage = (!pids.is_empty()).then(|| {
                    sys.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&pids),
                        true,
                        ProcessRefreshKind::nothing().with_cpu().with_memory(),
                    );
                    pids.iter()
                        .filter_map(|p| sys.process(*p))
                        .fold((0.0f32, 0u64), |(c, m), p| {
                            (c + p.cpu_usage(), m + p.memory())
                        })
                });
                if ticks.is_none() && usage.is_none() {
                    continue;
                }
                bridge.perf.push(PerfSample {
                    ts_ms: now_ms(),
                    tick_avg_ms: ticks.map(|t| t.0),
                    tick_max_ms: ticks.map(|t| t.1),
                    cpu: usage.map(|u| (u.0 / cpus).min(100.0)),
                    memory: usage.map(|u| u.1),
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hitches_are_read_from_the_console() {
        assert_eq!(
            parse_hitch("server thread hitch warning: timer interval of 1331 milliseconds"),
            Some(("server".into(), 1331))
        );
        assert_eq!(
            parse_hitch("^3network thread hitch warning: timer interval of 212 milliseconds^7"),
            Some(("network".into(), 212))
        );
        assert_eq!(
            parse_hitch("server thread hitch warning: timer interval of x"),
            None
        );
        assert_eq!(parse_hitch("hello world"), None);
    }

    #[test]
    fn ticks_are_averaged_per_sample() {
        let p = Perf::default();
        p.add_ticks(100.0, 2, 70.0);
        p.add_ticks(50.0, 3, 20.0);
        assert_eq!(p.take_ticks(), Some((30.0, 70.0)));
        assert_eq!(p.take_ticks(), None);
    }
}
