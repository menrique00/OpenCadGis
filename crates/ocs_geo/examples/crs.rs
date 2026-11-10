//! Command-line front end to the CRS engine, for checking coordinates by hand.
//!
//! ```text
//! cargo run -p ocs_geo --example crs -- utm -96.14 19.13
//! cargo run -p ocs_geo --example crs -- tf EPSG:4326 EPSG:32614 -96.14 19.13
//! cargo run -p ocs_geo --example crs -- info 32614
//! cargo run -p ocs_geo --example crs -- search utm 14
//! ```

use ocs_geo::crs::{utm_zone, CrsCatalog, Transformer};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cat = CrsCatalog::builtin();
    let num = |s: &str| -> f64 {
        s.parse()
            .unwrap_or_else(|_| fail(&format!("'{s}' is not a number")))
    };
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["utm", lon, lat] => match utm_zone(num(lon), num(lat)) {
            Ok(z) => println!(
                "zone {}  EPSG:{}  central meridian {}°  ({})",
                z.label(),
                z.epsg,
                z.central_meridian(),
                z.autodesk_code()
            ),
            Err(e) => fail(&e.to_string()),
        },
        ["tf", from, to, x, y] => {
            let t = Transformer::from_ids(&cat, from, to).unwrap_or_else(|e| fail(&e.to_string()));
            let (ox, oy) = t.transform(num(x), num(y)).unwrap_or_else(|e| fail(&e.to_string()));
            let (bx, by) = t.inverse().transform(ox, oy).unwrap_or_else(|e| fail(&e.to_string()));
            println!("{} -> {}", t.source().name, t.target().name);
            println!("  in : {x}, {y}");
            println!("  out: {ox:.9}, {oy:.9}");
            println!("  back: {bx:.9}, {by:.9}  (Δ {:.2e}, {:.2e})", bx - num(x), by - num(y));
        }
        ["info", id] => {
            let def = cat.get(id).unwrap_or_else(|| fail(&format!("unknown CRS '{id}'")));
            let p = def.parameters().unwrap_or_else(|e| fail(&e.to_string()));
            println!("{}  {}  ({:?})", def.id, def.name, def.kind);
            println!("  proj   : {}", def.proj);
            if !def.aliases.is_empty() {
                println!("  aliases: {}", def.aliases.join(", "));
            }
            if let Some(area) = &def.area {
                println!("  area   : {area}");
            }
            println!("  {p:#?}");
        }
        ["search", query @ ..] => {
            for def in cat.search(&query.join(" ")) {
                println!("{:<12} {}", def.id, def.name);
            }
        }
        _ => fail("usage: utm <lon> <lat> | tf <from> <to> <x> <y> | info <id> | search <words>"),
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(1)
}
