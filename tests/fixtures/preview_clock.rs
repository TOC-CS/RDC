use std::io::{self, Write};
fn main() -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for i in 0..1024_i64 {
        let age = [-1, 0, 1, 250, 1500, 2999, 3000, 3001, 4000][(i % 9) as usize];
        let skew: i64 = [-3001, -3000, -2999, -5, 0, 5, 2999, 3000, 3001][((i / 9) % 9) as usize];
        let start = 10000 + i * 10000;
        let stamp = 100000 + i * 10000;
        let show = (0..3000).contains(&age) && skew.abs() < 3000;
        writeln!(
            out,
            "{} {} {} {} {}",
            start,
            start + age,
            stamp,
            stamp + skew,
            i32::from(show)
        )?;
    }
    Ok(())
}
