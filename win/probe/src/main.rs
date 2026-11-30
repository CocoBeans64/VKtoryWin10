//! win-probe: phase 0 of the Windows 10 port (docs/win10/PHASE0.md).
//!
//! `win-probe [all|alias|bind|mesh]`; `PROBE_GPU=<part of the name>` picks the card
//! (default: the first discrete GPU).

mod alias;
mod bindcost;
mod dev;
mod mesh;
mod spv;
mod win;

fn main() {
    let which = std::env::args().nth(1).unwrap_or_else(|| "all".into());
    let d = match dev::Dev::new() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("device: {e}");
            std::process::exit(2);
        }
    };
    d.report();
    let tests: [(&str, &str, fn(&dev::Dev) -> dev::R<()>); 3] = [
        ("alias", "1. title memory: section views imported and bound twice into a sparse window", alias::run),
        ("bind", "2. cost of vkQueueBindSparse", bindcost::run),
        ("mesh", "3. wave sizes the driver picks", mesh::run),
    ];
    for (key, title, run) in tests {
        if which == "all" || which == key {
            println!("\n== {title}");
            if let Err(e) = run(&d) {
                dev::check(false, &format!("{key} stopped: {e}"));
            }
        }
    }
    let (pass, fail) = dev::tally();
    println!("\n{pass} passed, {fail} failed");
    unsafe { d.device.device_wait_idle().ok() };
    std::process::exit(if fail == 0 { 0 } else { 1 });
}
