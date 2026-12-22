//! What a model server says about its own work, read from `/metrics`. Two
//! kinds are understood: JSON with `live` and `requests`, as PolyStrata sends
//! it, and the text format of llama.cpp. What is not reported stays `None`.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStats {
    /// `idle`, `reading`, `generating` or `unloaded`.
    pub state: String,
    pub model: Option<String>,
    /// The server's own explanation of what it is doing or waiting for.
    pub summary: Option<String>,
    pub is_slowed: bool,
    pub tokens_per_second: Option<f64>,
    pub prompt_tokens_per_second: Option<f64>,
    pub prompt_read: Option<u64>,
    pub prompt_total: Option<u64>,
    pub generated: Option<u64>,
    pub queued: Option<u64>,
    pub context_tokens: Option<u64>,
    /// Share of all prompt tokens that did not have to be read again.
    pub prompt_cache_share: Option<f64>,
    /// Experts of a mixture-of-experts model that are held in VRAM.
    pub experts_held: Option<u64>,
    pub experts_total: Option<u64>,
    pub expert_cache_bytes: Option<u64>,
    pub requests: Vec<RequestStats>,
    pub total_requests: Option<u64>,
    pub total_output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestStats {
    pub started_ms: Option<u64>,
    pub seconds: Option<f64>,
    pub prompt_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub tokens_per_second: Option<f64>,
    pub prompt_tokens_per_second: Option<f64>,
    /// Share of the needed experts that were already in VRAM.
    pub vram_hit_share: Option<f64>,
    /// Of the rest, the share that was in RAM and not read from the SSD.
    pub ram_hit_share: Option<f64>,
    pub ssd_read_bytes: Option<u64>,
}

const MIB: f64 = 1024.0 * 1024.0;

/// `None` when the text is in neither of the known formats.
pub fn parse(body: &str) -> Option<EngineStats> {
    match serde_json::from_str::<Value>(body) {
        Ok(json) => json["live"].is_object().then(|| from_json(&json)),
        Err(_) => from_llama_cpp(body),
    }
}

fn share(part: Option<f64>, whole: Option<f64>) -> Option<f64> {
    Some((part? / whole.filter(|w| *w > 0.0)?).clamp(0.0, 1.0))
}

fn mebibytes(value: &Value) -> Option<u64> {
    value.as_f64().filter(|m| *m >= 0.0).map(|m| (m * MIB) as u64)
}

fn from_json(json: &Value) -> EngineStats {
    let (live, engine, totals, bottleneck) = (&json["live"], &json["engine"], &json["totals"], &json["bottleneck"]);
    let text = |value: &Value| value.as_str().map(str::to_string);
    EngineStats {
        state: text(&live["state"]).unwrap_or_else(|| "idle".into()),
        model: text(&engine["model"]),
        summary: text(&bottleneck["summary"]),
        is_slowed: matches!(bottleneck["severity"].as_str(), Some("warn" | "critical")),
        tokens_per_second: live["tok_s"].as_f64(),
        prompt_tokens_per_second: live["prefill_tok_s_mean"].as_f64(),
        prompt_read: live["prompt_read"].as_u64(),
        prompt_total: live["prompt_total"].as_u64().or(live["prompt_tokens"].as_u64()),
        generated: live["generated"].as_u64(),
        queued: live["queued"].as_u64(),
        context_tokens: engine["max_context"].as_u64(),
        prompt_cache_share: share(totals["reused"].as_f64(), totals["prompt_tokens"].as_f64()),
        experts_held: engine["expert_slots"].as_u64(),
        experts_total: engine["experts"].as_u64(),
        expert_cache_bytes: mebibytes(&engine["expert_cache_mib"]),
        requests: json["requests"].as_array().into_iter().flatten().map(request).collect(),
        total_requests: totals["requests"].as_u64(),
        total_output_tokens: totals["output_tokens"].as_u64(),
    }
}

fn request(entry: &Value) -> RequestStats {
    let (ram, file) = (entry["ram_blobs"].as_f64(), entry["file_blobs"].as_f64());
    let read = entry["prompt_read"].as_f64().filter(|tokens| *tokens > 0.0);
    let read_seconds = entry["prompt_ms"].as_f64().filter(|ms| *ms > 0.0).map(|ms| ms / 1000.0);
    RequestStats {
        started_ms: entry["time"].as_f64().map(|seconds| (seconds * 1000.0) as u64),
        seconds: entry["duration_s"].as_f64(),
        prompt_tokens: entry["prompt_tokens"].as_u64(),
        cached_tokens: entry["reused"].as_u64(),
        output_tokens: entry["output_tokens"].as_u64(),
        tokens_per_second: entry["decode_tok_s"].as_f64(),
        prompt_tokens_per_second: read.zip(read_seconds).map(|(tokens, seconds)| tokens / seconds),
        vram_hit_share: entry["hit_rate"].as_f64(),
        ram_hit_share: share(ram, ram.zip(file).map(|(ram, file)| ram + file)),
        ssd_read_bytes: mebibytes(&entry["file_mb"]),
    }
}

fn from_llama_cpp(text: &str) -> Option<EngineStats> {
    let value = |name: &str| {
        let line = text.lines().find(|line| line.strip_prefix(name).is_some_and(|rest| rest.starts_with([' ', '{'])))?;
        line.rsplit(' ').next()?.parse::<f64>().ok()
    };
    let working = value("llamacpp:requests_processing")?;
    Some(EngineStats {
        state: if working > 0.0 { "generating" } else { "idle" }.into(),
        // An average over everything since the server started.
        tokens_per_second: value("llamacpp:predicted_tokens_seconds"),
        prompt_tokens_per_second: value("llamacpp:prompt_tokens_seconds"),
        queued: value("llamacpp:requests_deferred").map(|n| n as u64),
        total_output_tokens: value("llamacpp:tokens_predicted_total").map(|n| n as u64),
        ..EngineStats::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_json_format() {
        let body = json!({
            "engine": { "model": "m", "max_context": 32768, "experts": 4000, "expert_slots": 1000, "expert_cache_mib": 2048 },
            "live": { "state": "generating", "tok_s": 31.5, "queued": 0, "generated": 12, "prompt_tokens": 900 },
            "totals": { "requests": 2, "prompt_tokens": 1000, "reused": 750, "output_tokens": 80 },
            "bottleneck": { "severity": "warn", "summary": "Cold experts streaming from SSD." },
            "requests": [{ "time": 10.5, "prompt_tokens": 500, "reused": 400, "prompt_read": 100, "prompt_ms": 500.0,
                "output_tokens": 40, "decode_tok_s": 30.0, "hit_rate": 0.8, "ram_blobs": 90, "file_blobs": 10, "file_mb": 1.5 }],
        });
        let stats = parse(&body.to_string()).unwrap();
        assert_eq!((stats.tokens_per_second, stats.prompt_cache_share, stats.is_slowed), (Some(31.5), Some(0.75), true));
        assert_eq!(stats.expert_cache_bytes, Some(2048 * 1024 * 1024));
        let request = &stats.requests[0];
        assert_eq!((request.vram_hit_share, request.ram_hit_share), (Some(0.8), Some(0.9)));
        assert_eq!((request.prompt_tokens_per_second, request.ssd_read_bytes), (Some(200.0), Some(1_572_864)));
    }

    #[test]
    fn missing_numbers_stay_missing() {
        let stats = parse(r#"{"live":{"state":"idle","tok_s":null},"totals":{"prompt_tokens":0,"reused":0},"requests":[{}]}"#).unwrap();
        assert_eq!((stats.tokens_per_second, stats.prompt_cache_share), (None, None));
        assert_eq!(stats.requests, [RequestStats::default()]);
    }

    #[test]
    fn reads_the_llama_cpp_format_and_refuses_others() {
        let text = "# HELP x y\nllamacpp:requests_processing 1\nllamacpp:predicted_tokens_seconds 24.5\nllamacpp:requests_deferred 2\n";
        let stats = parse(text).unwrap();
        assert_eq!((stats.state.as_str(), stats.tokens_per_second, stats.queued), ("generating", Some(24.5), Some(2)));
        assert_eq!(parse("<html>"), None);
        assert_eq!(parse("{}"), None);
    }
}
