//! T025: binary-size probe, baseline + nnnoiseless (embedded weights).
fn main() {
    let x = [std::env::args().count() as f32; 480];
    let mut y = [0f32; 480];
    nnnoiseless::DenoiseState::new().process_frame(&mut y, &x);
    println!("{}", y.iter().sum::<f32>());
}
