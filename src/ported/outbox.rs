//! Legacy compatibility adapter preserved for parity tests.
//! the source throws or raises: the caller gets an error there too. After changing a

/// Port of `retained` (`rust/adapters/outbox_adapter.py:8`).
use std::collections::BTreeSet;

pub fn retained(ids: Vec<i64>, services: Vec<bool>) -> Result<Vec<i64>, String> {
    Ok(ids
        .into_iter()
        .zip(services)
        .filter_map(|(id, service)| (!service).then_some(id))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}
#[cfg(test)]
mod tests {
    #[test]
    fn filters_service_and_deduplicates_content() -> Result<(), String> {
        assert_eq!(
            super::retained(vec![4, -1, 4, 2], vec![false, true, false, false])?,
            [2, 4]
        );
        Ok(())
    }
}
