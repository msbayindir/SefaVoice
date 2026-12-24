//! T025: binary-size probe, baseline (no engine). Compare with `size_rnnoise`, `size_dfn3`.
fn main() {
    let x = [std::env::args().count() as f32; 480];
    println!("{}", x.iter().sum::<f32>());
}
