//! Legacy compatibility adapter preserved for parity tests.
//! the source throws or raises: the caller gets an error there too. After changing a

/// Port of `check` (`rust/adapters/locking_adapter.py:11`).
pub fn check(
    generation: i64,
    current_generation: i64,
    stopping: bool,
    installed: bool,
) -> Result<serde_json::Value, String> {
    let refusal = "the secret-chat manager is stopping";
    Ok(
        serde_json::json!({"generation": (stopping || generation != current_generation).then_some(refusal), "current": (!installed).then_some(refusal)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_baseline_contract() -> Result<(), String> {
        let v = check(1, 2, false, true)?;
        assert!(v["generation"].is_string());
        assert!(v["current"].is_null());
        Ok(())
    }
}
