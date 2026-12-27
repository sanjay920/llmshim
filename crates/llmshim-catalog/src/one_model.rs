//! One model of the vendored catalog without the other 7,800.
//!
//! [`Catalog::vendored`] parses 4.7 MB of JSON and keeps every row: some 35 MB of memory and, in
//! WebAssembly, more than 150 ms. That is paid once in a process that lives. A host that starts for
//! one request, as the `transport` feature turned off describes, pays it each time.
//!
//! The build notes where each row stands in the text. A lookup folds only the rows whose name can
//! give the answer, with the code that folds all of them, so the answer is the same.

use crate::{aliases, variant, Catalog, VENDORED_SNAPSHOT};

/// The places of one model in the snapshot, each as its start and its length in bytes.
struct Row {
    name: (u32, u32),
    value: (u32, u32),
}

// The rows of each provider, in the order of the file.
include!(concat!(env!("OUT_DIR"), "/rows.rs"));

fn text((at, len): (u32, u32)) -> &'static str {
    &VENDORED_SNAPSHOT[at as usize..(at + len) as usize]
}

impl Catalog {
    /// The part of [`vendored`](Self::vendored) that decides what [`resolve`](Self::resolve) and
    /// [`lookup_id`](Self::lookup_id) give for `id`. It can hold more rows than that, and a row of
    /// another name changes no answer.
    pub(crate) fn vendored_about(id: &str) -> Self {
        let base = variant::strip_suffix(id);
        let about = |name: &str| can_name(id, name) || can_name(base, name);
        let mut catalog = Self::empty();
        if let Some(snapshot) = snapshot_of(about) {
            catalog
                .merge_models_dev(&snapshot, None)
                .expect("rows of the validated vendored catalog");
        }
        catalog.merge_builtins_about(about);
        catalog
    }
}

/// The vendored snapshot with only the models that `about` takes, or `None` for no model.
fn snapshot_of(about: impl Fn(&str) -> bool) -> Option<String> {
    let mut providers = Vec::new();
    for (provider, rows) in ROWS {
        let taken = rows.iter().filter(|row| about(text(row.name)));
        let models: Vec<_> = taken
            .map(|row| format!("\"{}\":{}", text(row.name), text(row.value)))
            .collect();
        if !models.is_empty() {
            let models = models.join(",");
            providers.push(format!("\"{provider}\":{{\"models\":{{{models}}}}}"));
        }
    }
    (!providers.is_empty()).then(|| format!("{{{}}}", providers.join(",")))
}

/// Whether `id` can be a spelling of the model `name`: with or without the provider or the region
/// before it, and with a dash for a dot. It is wider than the index of the catalog.
fn can_name(id: &str, name: &str) -> bool {
    let regions = aliases::REGION_PREFIXES.iter();
    let name = regions
        .filter_map(|region| name.strip_prefix(region))
        .next()
        .unwrap_or(name);
    let same = |(a, b): (u8, u8)| a == b || (matches!(a, b'.' | b'-') && matches!(b, b'.' | b'-'));
    id.len() >= name.len() && id.bytes().rev().zip(name.bytes().rev()).all(same)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names that the whole catalog knows and names that it does not know. All of the 40,000 known
    /// ones take minutes in a debug build. They passed on 2026-12-27.
    #[test]
    fn one_lookup_gives_the_answer_of_the_whole_catalog() {
        let whole = Catalog::vendored();
        let mut ids: Vec<&str> = whole.models.keys().map(String::as_str).collect();
        ids.extend(whole.spellings.keys().map(String::as_str));
        ids.extend(whole.bare_spellings.keys().map(String::as_str));
        assert!(ids.len() > 10_000);
        let missing = ["", "/", "openrouter/", "openrouter/vendor/no-such-model"];
        for (n, id) in ids.into_iter().step_by(11).chain(missing).enumerate() {
            let part = Catalog::vendored_about(id);
            assert_eq!(part.resolve(id), whole.resolve(id), "{id}");
            let id = format!("{id}{}", [":nitro", ":free", ":other"][n % 3]);
            let part = Catalog::vendored_about(&id);
            assert_eq!(part.lookup_id(&id), whole.lookup_id(&id), "{id}");
        }
    }

    #[test]
    fn a_lookup_holds_the_rows_of_its_name_only() {
        let part = Catalog::vendored_about("openrouter/deepseek/deepseek-v4.1-flash");
        assert!(part
            .resolve("openrouter/deepseek/deepseek-v4.1-flash")
            .is_some());
        assert!(part.models().count() < 100, "{}", part.models().count());
    }
}
