//! WHEN the images nobody has looked at yet may be examined.
//!
//! Loading the model takes most of the graphics card, so browsing never does it. The work is done
//! in rare, long sittings instead, by the rules the user set for chat-history's summaries
//! (`chat-history/lib/when.mjs`, where they are explained): at least twelve hours apart, leaning
//! towards the colder hours because the PC is a heater, longer when that heat is welcome, and any
//! hour that is not hot once it has been long enough. This file decides; `autocrop.rs` does the work.
//!
//! Games are not looked for here: local-llm-control does that for every app, and its brake is
//! asked before each image.

use chrono::{Datelike, Timelike};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, time::Duration};

pub const LOOK_EVERY: Duration = Duration::from_secs(30 * 60);
/// After the launch, when whoever started the app is about to use the PC.
pub const FIRST_LOOK: Duration = Duration::from_secs(2 * 60);
/// No look for this long means the PC was asleep or the app closed.
const LOOK_GAP_MS: i64 = 50 * 60_000;
const HOUR_MS: f64 = 3_600_000.0;

const MIN_GAP_HOURS: f64 = 12.0;
const RELAX_AFTER_HOURS: f64 = 16.0;
const ANY_HOUR_AFTER_HOURS: f64 = 20.0;
const ANY_HOUR_AFTER_AWAKE: f64 = 6.0;
const HOT_ALLOWED_AFTER_HOURS: f64 = 24.0;
const HEAT_IS_WELCOME_BELOW: f64 = 10.0;
const HOT_ABOVE: f64 = 22.0;
const COLD_MINUTES: u32 = 180;
const MILD_MINUTES: u32 = 60;

/// The user's own Weather app. Nothing here talks to a weather service.
const WEATHER_URL: &str = "http://127.0.0.1:5273/v1/weather/forecast?days=1";
/// Used when no temperature can be had: the usual shape of a day. Only its order matters.
const USUAL_DAY: [f64; 24] = [
    5.0, 4.0, 3.0, 2.0, 1.0, 0.0, 1.0, 2.0, 4.0, 6.0, 8.0, 10.0, 11.0, 12.0, 12.5, 12.0, 11.0, 10.0,
    9.0, 8.0, 7.5, 7.0, 6.5, 6.0,
];

/// Kept from look to look, in a file, so a restart does not start another sitting.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Diary {
    last_ended: Option<i64>,
    last_look: Option<i64>,
    /// Hours the PC has been up and waiting since the rest ended.
    awake: f64,
    temperatures: Option<Vec<f64>>,
    temperatures_at: i64,
}

impl Diary {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        let temp = path.with_extension("tmp");
        let saved = serde_json::to_string(self)
            .map_err(std::io::Error::other)
            .and_then(|text| fs::write(&temp, text))
            .and_then(|()| fs::rename(&temp, path));
        if let Err(error) = saved {
            eprintln!("Failed to save the auto-crop diary: {error}");
        }
    }

    pub fn sitting_ended(&mut self, now: i64) {
        self.last_ended = Some(now);
        self.awake = 0.0;
    }

    fn since_hours(&self, now: i64) -> f64 {
        self.last_ended.map_or(f64::INFINITY, |at| (now - at) as f64 / HOUR_MS)
    }

    /// Notes this look. `Err` is why there is nothing to do yet, in words for the settings panel.
    pub fn may_start(&mut self, now: i64) -> Result<(), String> {
        let gap = self.last_look.map(|at| now - at);
        self.last_look = Some(now);
        let since = self.since_hours(now);
        if since < MIN_GAP_HOURS {
            self.awake = 0.0;
            let left = ((MIN_GAP_HOURS - since) * HOUR_MS) as i64;
            return Err(format!("New images are examined in long sittings; the next can start at {}.", clock(now + left)));
        }
        match gap {
            Some(gap) if gap > LOOK_GAP_MS => Err("New images are examined in long sittings; looking again in half an hour.".into()),
            Some(gap) if gap > 0 => {
                self.awake += gap as f64 / HOUR_MS;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Minutes for a sitting now, or why this is not the hour for one.
    pub fn judge_hour(&self, now: i64) -> Result<u32, String> {
        let local = local(now);
        judge(self.temperatures.as_deref(), local.hour() as usize, local.month(), self.since_hours(now), self.awake)
    }

    /// Asking costs the Weather app a request to its service, so not at every look. It may be
    /// closed: yesterday's hours are still a good guess at which ones are cold.
    pub fn read_temperatures(&mut self, now: i64, agent: &ureq::Agent) {
        let age = now - self.temperatures_at;
        if self.temperatures.is_some() && (0..3 * 3_600_000).contains(&age) {
            return;
        }
        let read = agent
            .get(WEATHER_URL)
            .timeout(Duration::from_secs(12))
            .call()
            .ok()
            .and_then(|reply| reply.into_string().ok())
            .and_then(|text| parse_day(&text));
        if let Some(hours) = read {
            self.temperatures = Some(hours);
            self.temperatures_at = now;
        } else if !(0..72 * 3_600_000).contains(&age) {
            self.temperatures = None;
        }
    }
}

fn local(ms: i64) -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().with_timezone(&chrono::Local)
}

fn clock(ms: i64) -> String {
    let at = local(ms);
    format!("{}.{:02}", at.hour(), at.minute())
}

fn parse_day(text: &str) -> Option<Vec<f64>> {
    let reply: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut hours = [None; 24];
    for item in reply["forecast"]["items"].as_array()? {
        let hour = item["time"].as_str()?.split(':').next()?.parse::<usize>().ok()?;
        *hours.get_mut(hour)? = item["temp"].as_f64();
    }
    hours.into_iter().collect()
}

/// The hours of today stand for the coming 24 as well: at 22.00, "03" is tonight's.
fn judge(known: Option<&[f64]>, hour: usize, month: u32, since: f64, awake: f64) -> Result<u32, String> {
    let hours = known.filter(|hours| hours.len() == 24).unwrap_or(&USUAL_DAY);
    let known = std::ptr::eq(hours.as_ptr(), USUAL_DAY.as_ptr()).then_some(()).is_none();
    let welcome = if known { hours[hour] < HEAT_IS_WELCOME_BELOW } else { !(5..=9).contains(&month) };
    let minutes = if welcome { COLD_MINUTES } else { MILD_MINUTES };
    let base = if welcome { 0.5 } else { 1.0 / 3.0 };
    let share: f64 = if since >= ANY_HOUR_AFTER_HOURS || awake >= ANY_HOUR_AFTER_AWAKE {
        1.0
    } else if since >= RELAX_AFTER_HOURS {
        base + 1.0 / 3.0
    } else {
        base
    };
    let hot = |h: usize| known && hours[h] >= HOT_ABOVE;
    let fits = |h: usize| {
        let colder = hours.iter().filter(|t| **t < hours[h]).count() as f64;
        !hot(h) && ((3..8).contains(&h) || colder < share * 24.0)
    };
    if fits(hour) || (hot(hour) && since >= HOT_ALLOWED_AFTER_HOURS) {
        return Ok(minutes);
    }
    Err(match (1..24).map(|i| (hour + i) % 24).find(|h| fits(*h)) {
        Some(next) => format!("New images are examined in the colder hours, next from {next}.00."),
        None => "New images wait for a cooler day.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const H: i64 = 3_600_000;

    #[test]
    fn rests_twelve_hours_and_counts_awake_time_only() {
        let mut diary = Diary::default();
        assert!(diary.may_start(0).is_ok(), "never had one");
        diary.sitting_ended(H);
        assert!(diary.may_start(2 * H).is_err());
        diary.last_look = Some(13 * H - H / 2);
        assert!(diary.may_start(13 * H).is_ok());
        assert_eq!(diary.awake, 0.5);
        assert!(diary.may_start(16 * H).is_err(), "just woke up");
        assert_eq!(diary.awake, 0.5, "sleep adds nothing");
        assert!(diary.may_start(16 * H + H / 2).is_ok());
        assert_eq!(diary.awake, 1.0);
    }

    #[test]
    fn leans_towards_the_cold_hours_but_not_for_ever() {
        let day: Vec<f64> = USUAL_DAY.iter().map(|t| t + 8.0).collect(); // 8 to 20.5 degrees
        assert_eq!(judge(Some(&day), 5, 6, 12.0, 0.0), Ok(COLD_MINUTES));
        assert!(judge(Some(&day), 14, 6, 12.0, 0.0).unwrap_err().contains("from"));
        assert_eq!(judge(Some(&day), 14, 6, 20.0, 0.0), Ok(MILD_MINUTES));
        assert_eq!(judge(Some(&day), 14, 6, 13.0, 6.0), Ok(MILD_MINUTES));
        let hot = vec![25.0; 24];
        assert!(judge(Some(&hot), 4, 7, 23.0, 9.0).unwrap_err().contains("cooler day"));
        assert_eq!(judge(Some(&hot), 4, 7, 24.0, 0.0), Ok(MILD_MINUTES));
        assert_eq!(judge(None, 5, 12, 12.0, 0.0), Ok(COLD_MINUTES));
        assert_eq!(judge(None, 5, 7, 12.0, 0.0), Ok(MILD_MINUTES));
    }

    #[test]
    fn a_day_with_a_missing_hour_is_no_day() {
        let items: Vec<String> = (0..24).map(|h| format!(r#"{{"time":"{h:02}:00","temp":{h}.5}}"#)).collect();
        let text = |items: &[String]| format!(r#"{{"forecast":{{"items":[{}]}}}}"#, items.join(","));
        assert_eq!(parse_day(&text(&items)).unwrap()[23], 23.5);
        assert!(parse_day(&text(&items[..23])).is_none());
    }
}
