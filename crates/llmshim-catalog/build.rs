//! Notes where each model stands in the text of the vendored snapshot (`src/one_model.rs`).

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::{env, error::Error, fmt, fs, marker::PhantomData, path::Path};

const SNAPSHOT: &str = "data/models.dev.json";

/// The entries of a JSON object in the order of the file. A key with an escape is an error, because
/// the lookup compares the text of a name.
struct Entries<'a, V>(Vec<(&'a str, V)>);

impl<'de: 'a, 'a, V: Deserialize<'de>> Deserialize<'de> for Entries<'a, V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<'a, V>(PhantomData<Entries<'a, V>>);
        impl<'de: 'a, 'a, V: Deserialize<'de>> Visitor<'de> for Object<'a, V> {
            type Value = Entries<'a, V>;
            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

#[derive(serde::Deserialize)]
struct Provider<'a> {
    #[serde(borrow)]
    models: Entries<'a, &'a RawValue>,
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={SNAPSHOT}");
    let text = fs::read_to_string(SNAPSHOT)?;
    let place = |part: &str| (part.as_ptr() as usize - text.as_ptr() as usize, part.len());
    let providers: Entries<Provider> = serde_json::from_str(&text)?;
    let mut code = String::from("static ROWS: &[(&str, &[Row])] = &[\n");
    for (provider, Provider { models }) in &providers.0 {
        code += &format!("({provider:?}, &[\n");
        for (name, value) in &models.0 {
            let ((name_at, name_len), (at, len)) = (place(name), place(value.get()));
            code += &format!("Row {{ name: ({name_at}, {name_len}), value: ({at}, {len}) }},\n");
        }
        code += "]),\n";
    }
    code += "];\n";
    let out = env::var_os("OUT_DIR").ok_or("cargo sets OUT_DIR")?;
    fs::write(Path::new(&out).join("rows.rs"), code)?;
    Ok(())
}
