use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub struct Weights {
    pub fit: f64,
    pub parent: f64,
    pub channel: f64,
    pub fresh: f64,
    pub pop: f64,
    pub dup: f64,
    pub depth: f64,
    pub tau_days: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self { fit: 1.0, parent: 0.5, channel: 0.3, fresh: 0.2, pop: 0.1, dup: 0.8, depth: 0.15, tau_days: 365.0 }
    }
}

impl Weights {
    pub fn from_map(data: Option<&Map<String, Value>>) -> Self {
        let mut w = Self::default();
        let Some(map) = data else { return w; };
        let get = |k: &str, d: f64| map.get(k).and_then(|v| v.as_f64()).unwrap_or(d);
        w.fit = get("fit", w.fit);
        w.parent = get("parent", w.parent);
        w.channel = get("channel", w.channel);
        w.fresh = get("fresh", w.fresh);
        w.pop = get("pop", w.pop);
        w.dup = get("dup", w.dup);
        w.depth = get("depth", w.depth);
        w.tau_days = get("tau_days", w.tau_days);
        w
    }
}

#[derive(Clone, Debug)]
pub struct Gates {
    pub theta_min: f64,
    pub depth_max: i64,
    pub channel_cap: f64,
    pub channel_cap_min_sample: i64,
}

impl Default for Gates {
    fn default() -> Self {
        Self { theta_min: 0.35, depth_max: 8, channel_cap: 0.25, channel_cap_min_sample: 50 }
    }
}

pub struct ScoreInputs {
    pub fit_sim: f64,
    pub parent_sim: f64,
    pub same_channel: bool,
    pub published_at: Option<DateTime<Utc>>,
    pub view_count: Option<i64>,
    pub dup_sim: f64,
    pub depth: i64,
    pub parent_fanout: i64,
}

pub fn freshness(published_at: Option<DateTime<Utc>>, tau_days: f64, now: Option<DateTime<Utc>>) -> f64 {
    let Some(pub_at) = published_at else { return 0.0; };
    if tau_days <= 0.0 { return 0.0; }
    let now = now.unwrap_or_else(Utc::now);
    let age_days = ((now - pub_at).num_seconds() as f64 / 86400.0).max(0.0);
    (-age_days / tau_days).exp()
}

pub fn popularity(view_count: Option<i64>) -> f64 {
    match view_count { Some(v) if v > 0 => (v as f64).ln_1p() / 20.0, _ => 0.0 }
}

pub fn fanout_factor(children: i64) -> f64 {
    1.0 / (1.0 + children.max(0) as f64).ln_1p()
}

pub fn score_candidate(inputs: &ScoreInputs, w: &Weights, now: Option<DateTime<Utc>>) -> f64 {
    let fit = w.fit * inputs.fit_sim;
    let parent = w.parent * inputs.parent_sim * fanout_factor(inputs.parent_fanout);
    let channel = w.channel * if inputs.same_channel { 1.0 } else { 0.0 };
    let fresh = w.fresh * freshness(inputs.published_at, w.tau_days, now);
    let pop = w.pop * popularity(inputs.view_count);
    let dup = -w.dup * inputs.dup_sim.max(0.0);
    let depth = -w.depth * inputs.depth.max(0) as f64;
    fit + parent + channel + fresh + pop + dup + depth
}

pub fn gate_candidate(fit_sim: f64, depth: i64, same_channel_count: i64, total_pending: i64, gates: &Gates) -> (bool, Option<&'static str>) {
    if depth > gates.depth_max { return (false, Some("depth")); }
    if fit_sim < gates.theta_min { return (false, Some("drift")); }
    if total_pending >= gates.channel_cap_min_sample && total_pending > 0
        && (same_channel_count as f64 / total_pending as f64) > gates.channel_cap {
        return (false, Some("channel_cap"));
    }
    (true, None)
}
