use shellous_wayland::Wayland;

fn main() {
    let wayland = Wayland::connect().expect("yippee");
}
