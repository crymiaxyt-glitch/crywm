//! prints the clipboard's types and the start of each (debug helper)
fn main() {
    match cry_shell::clip::Clip::open() {
        None => println!("no clipboard (no data-control or empty)"),
        Some(mut c) => {
            println!("types: {:?}", c.types);
            for t in c.types.clone() {
                let d = c.read(&t, 1 << 20, std::time::Duration::from_secs(2));
                println!("{t}: {:?}", d.map(|d| String::from_utf8_lossy(&d[..d.len().min(80)]).into_owned()));
            }
        }
    }
}
