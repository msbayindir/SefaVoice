//! T025: binary-size probe, baseline + DeepFilterNet3 (libDF, tract, embedded weights).
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let x = [std::env::args().count() as f32; 480];
    let mut y = [0f32; 480];
    let mut m = DfTract::new(DfParams::default(), &RuntimeParams::default_with_ch(1))?;
    m.process(
        ArrayView2::from_shape((1, 480), &x)?,
        ArrayViewMut2::from_shape((1, 480), &mut y)?,
    )?;
    println!("{}", y.iter().sum::<f32>());
    Ok(())
}
