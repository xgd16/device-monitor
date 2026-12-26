//! 时钟页：秒级 tick、太阳/天气、世界时钟与时间进度渲染数据。

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, Timelike};
use serde_json::Value;
use slint::{ComponentHandle, Weak};
use std::sync::atomic::Ordering;

use crate::config::{LAT, LON, SUN_H0_DEG, TPS_H, TPS_POINTS, TPS_W};
use crate::format::polyline;
use crate::runtime::{
    TPS_SEQ, TPS_SEQ_DONE, TPS_STREAMS, TPS_WIN, UiInEventLoop, spawn_named, sync_model, ui_background_paused,
    ui_transition_active,
};
use crate::{App, Clk, Tok, Ui};

// ────────────────────────── 时钟页 tick ──────────────────────────

struct SunState {
    rise: f64,
    set: f64,
    noon: f64,
    day_len: f64,
    tomorrow: Option<(f64, f64)>,
    from_api: bool,
    at: Instant,
}

static SUN: OnceLock<Mutex<Option<SunState>>> = OnceLock::new();
static WORLD: OnceLock<Mutex<WorldCache>> = OnceLock::new();

type CityRowSigned = (String, String, String, String); // (name, mark, offset, time)
type WorldCache = Option<(Instant, Vec<CityRowSigned>)>;

fn sun() -> &'static Mutex<Option<SunState>> {
    SUN.get_or_init(|| Mutex::new(None))
}
fn world() -> &'static Mutex<WorldCache> {
    WORLD.get_or_init(|| Mutex::new(None))
}

/// NOAA 简化太阳位置公式（移植自 screen/clock.rs，西安坐标）。
fn sun_times(date: NaiveDate) -> Option<(f64, f64)> {
    const DEG: f64 = std::f64::consts::PI / 180.0;
    let days = (date - NaiveDate::from_ymd_opt(2000, 1, 1)?).num_days() as f64;
    let n = days + 0.0008;
    let j_star = n - LON / 360.0;
    let m = (357.5291 + 0.985_600_28 * j_star).rem_euclid(360.0);
    let c = 1.9148 * (m * DEG).sin() + 0.0200 * (2.0 * m * DEG).sin() + 0.0003 * (3.0 * m * DEG).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
    let j_transit = 2_451_545.0 + j_star + 0.0053 * (m * DEG).sin() - 0.0069 * (2.0 * lambda * DEG).sin();
    let sin_delta = (lambda * DEG).sin() * (23.44 * DEG).sin();
    let cos_delta = (1.0 - sin_delta * sin_delta).sqrt();
    let h0 = SUN_H0_DEG * DEG;
    let cos_omega = (h0.sin() - (LAT * DEG).sin() * sin_delta) / ((LAT * DEG).cos() * cos_delta);
    if !(-1.0..=1.0).contains(&cos_omega) {
        return None;
    }
    let omega = cos_omega.acos() / DEG;
    let tz = Local::now().offset().local_minus_utc() as f64 / 3600.0;
    let to_local = |j: f64| ((j + 0.5 + tz / 24.0).rem_euclid(1.0)) * 24.0;
    Some((to_local(j_transit - omega / 360.0), to_local(j_transit + omega / 360.0)))
}

fn solar_noon(date: NaiveDate) -> Option<f64> {
    let epoch = NaiveDate::from_ymd_opt(2000, 1, 1)?;
    sun_times(date).map(|_| {
        const DEG: f64 = std::f64::consts::PI / 180.0;
        let days = (date - epoch).num_days() as f64;
        let n = days + 0.0008;
        let j_star = n - LON / 360.0;
        let m = (357.5291 + 0.985_600_28 * j_star).rem_euclid(360.0);
        let c = 1.9148 * (m * DEG).sin() + 0.0200 * (2.0 * m * DEG).sin() + 0.0003 * (3.0 * m * DEG).sin();
        let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
        let j_transit = 2_451_545.0 + j_star + 0.0053 * (m * DEG).sin() - 0.0069 * (2.0 * lambda * DEG).sin();
        let tz = Local::now().offset().local_minus_utc() as f64 / 3600.0;
        ((j_transit + 0.5 + tz / 24.0).rem_euclid(1.0)) * 24.0
    })
}

fn hhmm(hours: f64) -> String {
    let h = hours.rem_euclid(24.0);
    let m = (h.fract() * 60.0).round() as i64;
    let h = h as i64 + m / 60;
    format!("{:02}:{:02}", h % 24, m % 60)
}

fn hm_span(hours: f64) -> String {
    let total = (hours * 60.0).round().max(0.0) as i64;
    format!("{}h{:02}m", total / 60, total % 60)
}

fn parse_hhmm(s: &str) -> Option<f64> {
    let (h, m) = s.split_once(':')?;
    Some(h.trim().parse::<f64>().ok()? + m.trim().parse::<f64>().ok()? / 60.0)
}

fn days_in_year(y: i32) -> i64 {
    if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 366 } else { 365 }
}

fn month_days(y: i32, m: u32) -> i64 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .zip(NaiveDate::from_ymd_opt(y, m, 1))
        .map(|(a, b)| (a - b).num_days())
        .unwrap_or(30)
}

fn short_span(secs: f64) -> String {
    let s = secs.max(0.0) as i64;
    if s >= 86400 {
        let d = s / 86400;
        let h = (s % 86400) / 3600;
        if h > 0 { format!("{d} 天 {h} 时") } else { format!("{d} 天") }
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

pub(crate) fn tick_clock(w: &Weak<App>) {
    // 翻页动画期间挂起秒 tick（后台更新同样被 UI_GATE 挡住），动画结束统一补拍；
    // 终端 App 打开期间后台整体暂停（隐藏页面不做无谓更新/重绘）。
    if ui_transition_active() || ui_background_paused() {
        return;
    }
    let Some(ui) = w.upgrade() else { return };
    // 熄屏降负载：跳过全部属性更新——没有变化 Slint 就不会重绘，
    // 秒级 timer 只剩一次空查询，GPU 归零。唤醒由 screen-watch 补 tick。
    if !ui.global::<Ui>().get_screen_on() {
        return;
    }
    tick_now(&ui);
}

/// tick 主体（亮屏路径）；熄屏唤醒瞬间由 screen-watch 在事件循环里直接调用。
pub(crate) fn tick_now(ui: &App) {
    let clk = ui.global::<Clk>();
    let now = Local::now();

    let hh = now.format("%H").to_string();
    let mm = now.format("%M").to_string();
    let ss = now.format("%S").to_string();
    clk.set_hh(hh.as_str().into());
    clk.set_mm(mm.as_str().into());
    clk.set_ss(ss.as_str().into());
    // 逐位数字：供 FlipClock 只翻动变化的那一位
    clk.set_hh1(hh.get(0..1).unwrap_or("-").into());
    clk.set_hh2(hh.get(1..2).unwrap_or("-").into());
    clk.set_mm1(mm.get(0..1).unwrap_or("-").into());
    clk.set_mm2(mm.get(1..2).unwrap_or("-").into());
    clk.set_ss1(ss.get(0..1).unwrap_or("-").into());
    clk.set_ss2(ss.get(1..2).unwrap_or("-").into());
    let sec = now.second();
    clk.set_sec_pct(sec as f32 / 60.0 * 100.0);
    clk.set_sec_str(format!("第 {sec} 秒 / 60").into());

    // 呼吸/脉冲相位：1Hz 步进（替代 iteration-count:-1 无限动画；后者令渲染循环不空闲）
    let secf = sec as f32;
    let breathe = |t: f32, period: f32| 0.5 - 0.5 * (std::f32::consts::TAU * t / period).cos();
    clk.set_glow_a(0.78 + 0.17 * breathe(secf, 10.4));
    clk.set_glow_b(0.40 + 0.12 * breathe(secf + 3.2, 12.8));
    clk.set_sun_halo(0.45 + 0.50 * breathe(secf, 2.0));
    ui.global::<Ui>().set_live_pulse(0.30 + 0.65 * breathe(secf, 2.0));

    // XTokenHub TPS：把 WS 2Hz 样本限量到 1Hz 落 UI（无新样本则不碰，不产生渲染）
    {
        let seq = TPS_SEQ.load(Ordering::Relaxed);
        if seq != TPS_SEQ_DONE.swap(seq, Ordering::Relaxed) {
            let vals: Vec<f32> = {
                let wnd = TPS_WIN.lock().unwrap_or_else(|p| p.into_inner());
                wnd.iter().copied().collect()
            };
            let (line, area) = polyline(&vals, TPS_W, TPS_H, "");
            let cur = vals.last().copied().unwrap_or(0.0);
            let avg = if vals.is_empty() { 0.0 } else { vals.iter().sum::<f32>() / vals.len() as f32 };
            let peak = vals.iter().cloned().fold(0.0f32, f32::max);
            let info = format!("滑窗均值 {avg:.0} · 峰值 {peak:.0} tokens/s · 采样 {}/{TPS_POINTS}", vals.len());
            let tok = ui.global::<Tok>();
            tok.set_tps(cur);
            tok.set_tps_str(format!("{cur:.0}").into());
            tok.set_streams(TPS_STREAMS.load(Ordering::Relaxed));
            tok.set_tps_line(line.into());
            tok.set_tps_area(area.into());
            tok.set_tps_info(info.into());
        }
    }

    let wd = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"][now.weekday().num_days_from_monday() as usize];
    clk.set_date_line(format!("{}月{}日  {wd}", now.month(), now.day()).into());

    let left_sec = 86400.0 - (now.hour() as f64 * 3600.0 + now.minute() as f64 * 60.0 + now.second() as f64);
    let ls = left_sec as i64;
    clk.set_meta1(
        format!(
            "第 {} 周 · 第 {} 天 / {} · 距零点 {:02}:{:02}:{:02}",
            now.iso_week().week(),
            now.ordinal(),
            days_in_year(now.year()),
            ls / 3600,
            (ls % 3600) / 60,
            ls % 60
        )
        .into(),
    );
    clk.set_meta2(
        format!(
            "时区 {} {} · 时间戳 {} · 第 {} 季度",
            now.format("%Z"),
            now.format("%:z"),
            now.timestamp(),
            (now.month() - 1) / 3 + 1
        )
        .into(),
    );

    // 时间进度（今日/本周/本月/本年）
    let sec_day = now.hour() as f64 * 3600.0 + now.minute() as f64 * 60.0 + now.second() as f64;
    let wd_f = now.weekday().num_days_from_monday() as f64;
    let dim = month_days(now.year(), now.month()) as f64;
    let doy = now.ordinal() as f64;
    let diy = days_in_year(now.year()) as f64;
    let rows = vec![
        ("今日", sec_day / 86400.0 * 100.0, short_span(86400.0 - sec_day)),
        (
            "本周",
            (wd_f * 86400.0 + sec_day) / (7.0 * 86400.0) * 100.0,
            short_span(7.0 * 86400.0 - wd_f * 86400.0 - sec_day),
        ),
        (
            "本月",
            ((now.day() as f64 - 1.0) * 86400.0 + sec_day) / (dim * 86400.0) * 100.0,
            short_span((dim - now.day() as f64) * 86400.0 + left_sec),
        ),
        (
            "本年",
            ((doy - 1.0) * 86400.0 + sec_day) / (diy * 86400.0) * 100.0,
            short_span((diy - doy) * 86400.0 + left_sec),
        ),
    ];
    let prog: Vec<crate::ProgRow> = rows
        .into_iter()
        .map(|(l, p, r)| crate::ProgRow {
            label: l.into(),
            pct: p as f32,
            pct_str: format!("{p:.1}").into(),
            left: r.into(),
        })
        .collect();
    clk.set_prog(sync_model(clk.get_prog(), prog));

    // 世界时钟（30s 缓存子进程）
    {
        let mut g = world().lock().unwrap_or_else(|p| p.into_inner());
        let stale = g.as_ref().map(|(t, _)| t.elapsed() >= Duration::from_secs(30)).unwrap_or(true);
        if stale {
            *g = Some((Instant::now(), fetch_world()));
        }
        if let Some((_, rows)) = g.as_ref() {
            let cities: Vec<crate::CityRow> = rows
                .iter()
                .map(|(n, m, o, t)| crate::CityRow { name: n.into(), mark: m.into(), offset: o.into(), time: t.into() })
                .collect();
            clk.set_world(sync_model(clk.get_world(), cities));
        }
    }

    // 日出日落：30s 重算一次（吸收天气更新），相位每秒推进
    {
        let mut g = sun().lock().unwrap_or_else(|p| p.into_inner());
        let stale = g.as_ref().map(|s| s.at.elapsed() >= Duration::from_secs(30)).unwrap_or(true);
        if stale {
            let today = now.date_naive();
            let (rise, set, from_api) = weather_sun(today);
            let noon = solar_noon(today).unwrap_or(12.0);
            let tomorrow = weather_sun2().or_else(|| today.succ_opt().and_then(sun_times));
            *g = Some(SunState {
                rise,
                set,
                noon,
                day_len: (set - rise).rem_euclid(24.0),
                tomorrow,
                from_api,
                at: Instant::now(),
            });
        }
        if let Some(s) = g.as_ref() {
            let now_h = now.hour() as f64 + now.minute() as f64 / 60.0 + now.second() as f64 / 3600.0;
            let is_day = now_h >= s.rise && now_h <= s.set;
            let night_len = (24.0 - s.day_len).max(0.01);
            let (pct, line) = if is_day {
                (
                    (now_h - s.rise) / s.day_len * 100.0,
                    format!("白天 · 剩余 {}", hm_span(s.set - now_h)),
                )
            } else {
                let elapsed = if now_h < s.rise { 24.0 - s.set + now_h } else { now_h - s.set };
                (
                    elapsed / night_len * 100.0,
                    format!("夜间 · 距日出 {}", hm_span((24.0 - now_h + s.rise).rem_euclid(24.0))),
                )
            };
            clk.set_sun_rise(hhmm(s.rise).into());
            clk.set_sun_set(hhmm(s.set).into());
            clk.set_day_len(hm_span(s.day_len).into());
            clk.set_noon(hhmm(s.noon).into());
            clk.set_is_day(is_day);
            clk.set_phase_pct(pct as f32);
            clk.set_phase_line(line.into());
            clk.set_sun_src(if s.from_api { "来源 天气接口" } else { "来源 本地推算" }.into());
            if let Some((r2, s2)) = s.tomorrow {
                let len2 = (s2 - r2).rem_euclid(24.0);
                let delta = ((len2 - s.day_len) * 60.0).round() as i64;
                clk.set_tomorrow(
                    format!(
                        "明日 {} / {} · 昼长 {}（{}{}m）",
                        hhmm(r2),
                        hhmm(s2),
                        hm_span(len2),
                        if delta > 0 { "+" } else { "" },
                        delta
                    )
                    .into(),
                );
            }
            // 弧线（固定 420x76 盒）+ 太阳位置
            clk.set_sun_arc("M 12 66 L 408 66 M 12 66 A 377.5 377.5 0 0 1 408 66".into());
            let t = if is_day {
                ((now_h - s.rise) / s.day_len).clamp(0.0, 1.0)
            } else if now_h < s.rise {
                0.0
            } else {
                1.0
            };
            let half = (198.0_f64 / 377.5).asin();
            let phi = -half + t * 2.0 * half;
            clk.set_sun_x((210.0 + 377.5 * phi.sin()) as f32);
            clk.set_sun_y((387.5 - 377.5 * phi.cos()) as f32);
        }
    }
}

type SunPair = Option<(f64, f64)>;

static WEATHER: OnceLock<Mutex<WeatherNow>> = OnceLock::new();

#[derive(Default, Clone)]
struct WeatherNow {
    ok: bool,
    #[allow(dead_code)]
    updated: Option<Instant>,
    temp_c: f64,
    feels_c: f64,
    humidity: f64,
    code: u32,
    wind_ms: f64,
    wind_dir: f64,
    t_max: f64,
    t_min: f64,
    precip_prob: f64,
    precip_mm: f64,
    sunrise: Option<String>,
    sunset: Option<String>,
    sunrise2: Option<String>,
    sunset2: Option<String>,
}

fn weather_cell() -> &'static Mutex<WeatherNow> {
    WEATHER.get_or_init(|| Mutex::new(WeatherNow::default()))
}

/// 当日 (日出, 日落, 是否来自天气接口)：优先接口，退回本地推算。
fn weather_sun(today: NaiveDate) -> (f64, f64, bool) {
    let g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
    if let (Some(r), Some(st)) = (g.sunrise.as_deref(), g.sunset.as_deref())
        && let (Some(rh), Some(sh)) = (parse_hhmm(r), parse_hhmm(st))
    {
        return (rh, sh, true);
    }
    drop(g);
    let (r, s) = sun_times(today).unwrap_or((6.5, 18.5));
    (r, s, false)
}

fn weather_sun2() -> SunPair {
    let g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
    let r = g.sunrise2.as_deref().and_then(parse_hhmm);
    let s = g.sunset2.as_deref().and_then(parse_hhmm);
    r.zip(s)
}

fn fetch_world() -> Vec<CityRowSigned> {
    const CITIES: &[(&str, &str)] = &[
        ("东京", "Asia/Tokyo"),
        ("伦敦", "Europe/London"),
        ("纽约", "America/New_York"),
        ("洛杉矶", "America/Los_Angeles"),
        ("巴黎", "Europe/Paris"),
        ("UTC", "UTC"),
    ];
    let today = Local::now().date_naive();
    let mut out = Vec::new();
    for (name, tz) in CITIES {
        let ok = std::process::Command::new("date")
            .env("TZ", tz)
            .arg("+%H:%M|%z|%Y-%m-%d")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        match ok {
            Some(s) => {
                let mut it = s.split('|');
                let time = it.next().unwrap_or("--:--").to_string();
                let raw = it.next().unwrap_or("?");
                // +0900 → +09:00（%z 两侧平台都支持）
                let offset = if raw.len() == 5 { format!("{}:{}", &raw[..3], &raw[3..]) } else { raw.to_string() };
                let mark = it
                    .next()
                    .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    .map(|d| match (d - today).num_days() {
                        -1 => " · 昨天",
                        1 => " · 明天",
                        _ => "",
                    })
                    .unwrap_or("");
                out.push((name.to_string(), mark.to_string(), offset, time));
            }
            None => out.push((name.to_string(), String::new(), "?".into(), "--:--".into())),
        }
    }
    out
}

/// 天气线程：curl Open-Meteo（设备无 TLS 版 ureq，直连失败再试绕代理），15 分钟一刷。
pub(crate) fn spawn_weather_feed(w: Weak<App>) {
    spawn_named("weather-feed", move || {
        loop {
            if let Some(wv) = fetch_weather() {
                let ok = wv.ok;
                let note =
                    if ok { "西安 · Open-Meteo".to_string() } else { "离线 · 显示上次数据".to_string() };
                let (temp_s, desc, wet) = if ok {
                    (format!("{:.0}", wv.temp_c), code_desc(wv.code).to_string(), is_wet(wv.code))
                } else {
                    ("--".into(), "--".into(), false)
                };
                let feels = format!("体感 {:.0}°", wv.feels_c);
                let wind = format!("{} {:.1} m/s", wind_dir_cn(wv.wind_dir), wv.wind_ms);
                let range = format!("今日 {:.0}~{:.0}°C · 降水概率 {:.0}%", wv.t_min, wv.t_max, wv.precip_prob);
                let extra = format!(
                    "湿度 {:.0}% · 降水 {:.1}mm · 日出 {} · 日落 {}",
                    wv.humidity,
                    wv.precip_mm,
                    wv.sunrise.clone().unwrap_or_else(|| "--:--".into()),
                    wv.sunset.clone().unwrap_or_else(|| "--:--".into()),
                );
                {
                    let mut g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
                    if ok {
                        *g = wv.clone();
                    }
                }
                let ok2 = ok;
                w.ui_in_event_loop(move |ui| {
                    let clk = ui.global::<Clk>();
                    clk.set_w_ok(ok2);
                    clk.set_w_temp(temp_s.into());
                    clk.set_w_desc(desc.into());
                    clk.set_w_wet(wet);
                    clk.set_w_feels(feels.into());
                    clk.set_w_wind(wind.into());
                    clk.set_w_range(range.into());
                    clk.set_w_extra(extra.into());
                    clk.set_w_note(note.into());
                })
                .ok();
            }
            std::thread::sleep(Duration::from_secs(900));
        }
    });
}

fn fetch_weather() -> Option<WeatherNow> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={LAT}&longitude={LON}\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,\
wind_speed_10m,wind_direction_10m,precipitation\
         &daily=temperature_2m_max,temperature_2m_min,precipitation_probability_max,sunrise,sunset\
         &wind_speed_unit=ms&timezone=Asia%2FShanghai&forecast_days=2"
    );
    let attempts: [Vec<&str>; 2] = [
        vec!["-s", "--max-time", "20", "-H", "Accept: application/json", &url],
        vec!["-s", "--max-time", "20", "--noproxy", "*", "-H", "Accept: application/json", &url],
    ];
    for args in &attempts {
        if let Ok(out) = std::process::Command::new("curl").args(args).output()
            && out.status.success()
            && let Some(w) = parse_weather(&String::from_utf8_lossy(&out.stdout))
        {
            return Some(WeatherNow { ok: true, updated: Some(Instant::now()), ..w });
        }
    }
    // 失败：保留上次数据（ok 置 false 让界面标注离线）
    let g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
    let mut w = g.clone();
    w.ok = false;
    drop(g);
    Some(w)
}

fn parse_weather(body: &str) -> Option<WeatherNow> {
    let v: Value = serde_json::from_str(body).ok()?;
    let cur = v.get("current")?;
    let daily = v.get("daily")?;
    let num = |o: &Value, k: &str| o.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let nth = |o: &Value, k: &str, i: usize| -> Option<String> {
        o.get(k)?.as_array()?.get(i)?.as_str().map(|s| s.to_string())
    };
    let first_num = |o: &Value, k: &str| {
        o.get(k).and_then(|x| x.as_array()).and_then(|a| a.first()).and_then(|v| v.as_f64()).unwrap_or(0.0)
    };
    let hhmm_of = |s: Option<String>| -> Option<String> {
        s.and_then(|s| s.split('T').nth(1).map(|t| t.chars().take(5).collect()))
    };
    Some(WeatherNow {
        temp_c: num(cur, "temperature_2m"),
        feels_c: num(cur, "apparent_temperature"),
        humidity: num(cur, "relative_humidity_2m"),
        code: num(cur, "weather_code") as u32,
        wind_ms: num(cur, "wind_speed_10m"),
        wind_dir: num(cur, "wind_direction_10m"),
        t_max: first_num(daily, "temperature_2m_max"),
        t_min: first_num(daily, "temperature_2m_min"),
        precip_prob: first_num(daily, "precipitation_probability_max"),
        precip_mm: num(cur, "precipitation"),
        sunrise: hhmm_of(nth(daily, "sunrise", 0)),
        sunset: hhmm_of(nth(daily, "sunset", 0)),
        sunrise2: hhmm_of(nth(daily, "sunrise", 1)),
        sunset2: hhmm_of(nth(daily, "sunset", 1)),
        ..Default::default()
    })
}

fn code_desc(c: u32) -> &'static str {
    match c {
        0 => "晴",
        1 => "少云",
        2 => "多云",
        3 => "阴",
        45 | 48 => "雾",
        51 => "小毛毛雨",
        53 => "毛毛雨",
        55 => "大毛毛雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 | 67 => "冻雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        80 => "小阵雨",
        81 => "中阵雨",
        82 => "大阵雨",
        95 => "雷阵雨",
        96 | 99 => "雷阵雨伴冰雹",
        _ => "未知",
    }
}

fn wind_dir_cn(deg: f64) -> &'static str {
    const DIRS: [&str; 8] = ["北", "东北", "东", "东南", "南", "西南", "西", "西北"];
    let idx = (((deg % 360.0) + 360.0) % 360.0 / 45.0).round() as usize % 8;
    DIRS[idx]
}

fn is_wet(c: u32) -> bool {
    matches!(c, 51..=67 | 71..=77 | 80..=82 | 85 | 86 | 95..=99)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_parser_extracts_current_and_daily() {
        let body = r#"{
            "current": {
                "temperature_2m": 21.5, "relative_humidity_2m": 52,
                "apparent_temperature": 20.0, "weather_code": 2,
                "wind_speed_10m": 3.2, "wind_direction_10m": 135,
                "precipitation": 0.0
            },
            "daily": {
                "temperature_2m_max": [27.0, 26.0],
                "temperature_2m_min": [17.0, 16.0],
                "precipitation_probability_max": [10, 20],
                "sunrise": ["2026-12-25T07:30", "2026-12-26T07:31"],
                "sunset": ["2026-12-25T17:40", "2026-12-26T17:41"]
            }
        }"#;
        let w = parse_weather(body).expect("应解析样例天气");
        assert!((w.temp_c - 21.5).abs() < f64::EPSILON);
        assert_eq!(w.code, 2);
        assert_eq!(w.sunrise.as_deref(), Some("07:30"));
        assert_eq!(w.sunset2.as_deref(), Some("17:41"));
        assert_eq!(code_desc(2), "多云");
        assert!(is_wet(61));
        assert!(!is_wet(0));
    }

    #[test]
    fn time_helpers_are_bounded() {
        assert_eq!(hhmm(25.5), "01:30");
        assert_eq!(hm_span(1.5), "1h30m");
        assert_eq!(month_days(2024, 2), 29);
        assert_eq!(month_days(2025, 12), 31);
        assert_eq!(days_in_year(2024), 366);
    }

    #[test]
    fn solar_times_available_for_xian() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 25).expect("有效日期");
        let (rise, set) = sun_times(date).expect("西安应能算出日出日落");
        assert!((5.0..=9.0).contains(&rise), "冬季日出应在清晨: {rise}");
        assert!((16.0..=19.0).contains(&set), "冬季日落应在傍晚: {set}");
        assert!(rise < set);
    }
}
