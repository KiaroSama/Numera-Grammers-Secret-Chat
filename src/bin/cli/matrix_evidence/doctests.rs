use super::strip_ansi;

const REQUIRED: [&str; 3] = ["src/lib.rs", "src/manager/mod.rs", "src/export/mod.rs"];

fn without_line(name: &str) -> &str {
    name.rsplit_once(" (line ")
        .and_then(|(base, suffix)| {
            let digits = suffix.strip_suffix(')')?;
            (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(base)
        })
        .unwrap_or(name)
}

pub(super) fn check_doctests(text: &str) -> Result<(), &'static str> {
    let text = strip_ansi(text);
    let mut passing = [false; REQUIRED.len()];
    let mut saw_summary = false;
    let mut reported_passed = 0usize;
    let mut passing_rows = 0usize;
    for line in text.lines().map(str::trim) {
        if line.starts_with("test result: FAILED") || line.contains("error: doctest failed") {
            return Err("A documentation test failed");
        }
        if line.starts_with("test result: ok.") {
            let passed = super::count(line, "passed;")
                .map_err(|_| "Malformed documentation test summary")?;
            reported_passed = reported_passed
                .checked_add(passed)
                .ok_or("Malformed documentation test summary")?;
            let failed = super::count(line, "failed;")
                .map_err(|_| "Malformed documentation test summary")?;
            let ignored = super::count(line, "ignored;")
                .map_err(|_| "Malformed documentation test summary")?;
            let measured = super::count(line, "measured;")
                .map_err(|_| "Malformed documentation test summary")?;
            let filtered = super::count(line, "filtered")
                .map_err(|_| "Malformed documentation test summary")?;
            if failed != 0 || ignored != 0 || measured != 0 || filtered != 0 {
                return Err("A documentation test was ignored, measured, or filtered");
            }
            saw_summary = true;
        }
        if let Some((name, status)) = line
            .strip_prefix("test ")
            .and_then(|line| line.rsplit_once(" ... "))
        {
            if status == "ignored" || status.starts_with("ignored,") {
                return Err("A documentation test was ignored");
            }
            if status == "FAILED" {
                return Err("A documentation test failed");
            }
            if status == "ok" {
                passing_rows = passing_rows
                    .checked_add(1)
                    .ok_or("Too many documentation test rows")?;
                let name = without_line(name);
                let file = name
                    .split_once(" - ")
                    .map_or_else(|| name.strip_suffix(" -").unwrap_or(name), |(file, _)| file);
                let file = file.replace('\\', "/");
                if let Some(index) = REQUIRED.iter().position(|path| *path == file) {
                    passing[index] = true;
                }
            }
        }
    }
    if saw_summary && reported_passed != passing_rows {
        return Err("Documentation test summary does not match passing rows");
    }
    if saw_summary && passing.into_iter().all(|passed| passed) {
        Ok(())
    } else {
        Err("One or more required documentation modules did not pass a doctest")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctest_gate_accepts_shifted_lines_and_rejects_missing_modules() {
        let log = "test src/lib.rs - (line 5) ... ok\n\
                   test src/manager/mod.rs - add (line 37) ... ok\n\
                   test src/export/mod.rs - (line 65) ... ok\n\
                   test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
        assert!(check_doctests(log).is_ok());
        assert!(check_doctests(&log.replace("(line 37)", "(line 512)")).is_ok());
        assert!(check_doctests(&log.replace("src/export/mod.rs", "src/unknown.rs")).is_err());
        assert!(check_doctests(&log.replace("result: ok.", "result: FAILED.")).is_err());
        assert!(check_doctests(&log.replace("0 failed;", "1 failed;")).is_err());
        assert!(check_doctests(&log.replace("0 ignored;", "1 ignored;")).is_err());
        assert!(check_doctests(&log.replace("0 measured;", "1 measured;")).is_err());
        assert!(check_doctests(&log.replace("0 filtered out", "1 filtered out")).is_err());
        assert!(check_doctests(&log.replace("... ok\n", "... ignored\n")).is_err());
        for count in ["0 passed;", "2 passed;", "4 passed;", "x passed;", ""] {
            assert!(check_doctests(&log.replace("3 passed;", count)).is_err());
        }
        let extra = log.replace(
            "test result: ok. 3 passed;",
            "test src/extra.rs - (line 1) ... ok\ntest result: ok. 4 passed;",
        );
        assert!(check_doctests(&extra).is_ok());
        let split = log.replace(
            "test src/export/mod.rs - (line 65) ... ok\ntest result: ok. 3 passed;",
            "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n\
             test src/export/mod.rs - (line 65) ... ok\ntest result: ok. 1 passed;",
        );
        assert!(check_doctests(&split).is_ok());
        let truncated = extra.replace("test src/extra.rs - (line 1) ... ok\n", "");
        assert!(check_doctests(&truncated).is_err());
        let failed = log.replace(
            "test result: ok.",
            "test src/extra.rs - (line 1) ... FAILED\ntest result: ok.",
        );
        assert!(check_doctests(&failed).is_err());
    }
}
