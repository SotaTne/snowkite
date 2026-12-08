//! WPT `testharness.js` configuration, completion hooks, and outcome classification.

use serde::Deserialize;

/// Disable the HTML result table while collecting results through the completion callback.
pub(super) const DISABLE_HARNESS_OUTPUT: &[u8] =
    b"\nif (typeof globalThis.setup === 'function') globalThis.setup({ output: false });\n";

pub const WPT_INIT_HOOK_JS: &str = r#"(() => {
  globalThis.__snowkite_wpt_result = null;
  globalThis.__snowkite_wpt_hooked = false;
  globalThis.__snowkite_wpt_on_complete = (tests, harness) => {
    globalThis.__snowkite_wpt_result = {
      has_harness: true,
      harness_status: harness && typeof harness.status === "number" ? harness.status : -1,
      harness_message: harness && harness.message != null ? String(harness.message) : null,
      subtests: (tests || []).map((sub) => ({
        name: String(sub.name ?? ""),
        status: typeof sub.status === "number" ? sub.status : -1,
        message: sub.message != null ? String(sub.message) : null,
      })),
    };
  };
  globalThis.__snowkite_wpt_attach = () => {
    if (globalThis.__snowkite_wpt_hooked) return true;
    const acc = globalThis.add_completion_callback;
    if (typeof acc !== "function") return false;
    try {
      acc(globalThis.__snowkite_wpt_on_complete);
      globalThis.__snowkite_wpt_hooked = true;
      return true;
    } catch {
      return false;
    }
  };
})()"#;

/// Sentinel returned by [`WPT_DISPATCH_AND_MAYBE_SCRAPE_JS`] when `testharness.js`
/// did not attach (e.g. CSS reftests), allowing the executor to skip the event loop.
pub const NO_HARNESS_SENTINEL: &str = "__SNOWKITE_NO_HARNESS__";

/// Lightweight predicate evaluated each event-loop turn to exit as soon as
/// `testharness.js` invokes its completion callback.
pub const HARNESS_DONE_CHECK_JS: &str = r#"globalThis.__snowkite_wpt_result ? "1" : "0""#;

/// Dispatches `DOMContentLoaded` and `load`, then immediately returns:
/// - serialized result JSON if `testharness.js` completed synchronously,
/// - [`NO_HARNESS_SENTINEL`] if `testharness.js` never attached, or
/// - an empty string when async work remains.
pub const WPT_DISPATCH_AND_MAYBE_SCRAPE_JS: &str = r#"(() => {
  globalThis.__snowkite_wpt_attach?.();
  if (!globalThis.__snowkite_wpt_hooked) {
    return "__SNOWKITE_NO_HARNESS__";
  }
  try {
    if (typeof document !== "undefined" && typeof Event === "function") {
      document.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true }));
    }
  } catch {}
  try {
    if (typeof window !== "undefined" && typeof Event === "function") {
      window.dispatchEvent(new Event("load"));
    }
  } catch {}
  if (globalThis.__snowkite_wpt_result) {
    return JSON.stringify(globalThis.__snowkite_wpt_result);
  }
  return "";
})()"#;

pub const HARNESS_SCRAPE_JS: &str = r#"(() => {
  if (globalThis.__snowkite_wpt_result) {
    return JSON.stringify(globalThis.__snowkite_wpt_result);
  }
  return JSON.stringify({
    has_harness: false,
    harness_status: -1,
    harness_message: null,
    subtests: [],
  });
})()"#;

#[derive(Debug, Deserialize)]
struct WptPageResult {
    has_harness: bool,
    harness_status: i32,
    harness_message: Option<String>,
    subtests: Vec<WptSubtest>,
}

#[derive(Debug, Deserialize)]
struct WptSubtest {
    name: String,
    status: i32,
    message: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileOutcome {
    Pass {
        sub_passed: usize,
        sub_total: usize,
    },
    Fail {
        sub_passed: usize,
        sub_total: usize,
        detail: String,
    },
    Timeout,
    Error(String),
}

pub fn classify_page_result(raw_json: &str) -> FileOutcome {
    let parsed: WptPageResult = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => return FileOutcome::Error(format!("invalid harness JSON: {e}")),
    };
    if !parsed.has_harness {
        return FileOutcome::Error("testharness.js did not initialize".to_string());
    }
    let sub_total = parsed.subtests.len();
    let sub_passed = parsed.subtests.iter().filter(|s| s.status == 0).count();
    if parsed.harness_status == 0 && sub_passed == sub_total && sub_total > 0 {
        return FileOutcome::Pass {
            sub_passed,
            sub_total,
        };
    }

    let mut detail = format!("harness={}", parsed.harness_status);
    if let Some(msg) = parsed.harness_message.as_deref() {
        detail.push_str(&format!(" [{}]", truncate(msg, 80)));
    }
    if let Some(first_fail) = parsed.subtests.iter().find(|s| s.status != 0) {
        let msg = first_fail.message.as_deref().unwrap_or("");
        detail.push_str(&format!(
            " firstFail=\"{}\": {}",
            truncate(&first_fail.name, 40),
            truncate(msg, 80)
        ));
    }
    FileOutcome::Fail {
        sub_passed,
        sub_total,
        detail,
    }
}

pub fn first_line(s: &str) -> String {
    truncate(s.lines().next().unwrap_or(s), 120)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_page_result_distinguishes_pass_fail_and_missing_harness() {
        let pass = r#"{"has_harness":true,"harness_status":0,"harness_message":null,"subtests":[{"name":"a","status":0,"message":null}]}"#;
        assert_eq!(
            classify_page_result(pass),
            FileOutcome::Pass {
                sub_passed: 1,
                sub_total: 1,
            }
        );

        let fail = r#"{"has_harness":true,"harness_status":0,"harness_message":null,"subtests":[{"name":"a","status":0,"message":null},{"name":"b","status":1,"message":"boom"}]}"#;
        assert!(matches!(
            classify_page_result(fail),
            FileOutcome::Fail {
                sub_passed: 1,
                sub_total: 2,
                ..
            }
        ));

        let missing =
            r#"{"has_harness":false,"harness_status":-1,"harness_message":null,"subtests":[]}"#;
        assert!(matches!(
            classify_page_result(missing),
            FileOutcome::Error(_)
        ));
    }
}
