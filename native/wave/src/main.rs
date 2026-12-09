use std::io::{self, Read, Write};

const MAX_BYTES: usize = 4_000_000;

fn peaks(data: &[u8], width: usize) -> Option<Vec<(i16, i16)>> {
    if data.is_empty()
        || data.len() > MAX_BYTES
        || !data.len().is_multiple_of(2)
        || !(1..=1600).contains(&width)
    {
        return None;
    }
    let n = data.len() / 2;
    let mut result = Vec::with_capacity(width);
    for i in 0..width {
        let left = i * n / width;
        let right = ((i + 1) * n / width).max(left + 1);
        let mut low = i16::MAX;
        let mut high = i16::MIN;
        for bytes in data[2 * left..2 * right].chunks_exact(2) {
            let sample = i16::from_le_bytes([bytes[0], bytes[1]]);
            low = low.min(sample);
            high = high.max(sample);
        }
        result.push((low, high));
    }
    Some(result)
}

fn main() -> io::Result<()> {
    let mut data = Vec::new();
    io::stdin()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    let width = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let bins = peaks(&data, width).ok_or(io::ErrorKind::InvalidInput)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for (lo, hi) in bins {
        out.write_all(&lo.to_le_bytes())?;
        out.write_all(&hi.to_le_bytes())?;
    }
    out.flush()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_extremes_silence_uneven_tail() {
        let data: Vec<u8> = [-32768i16, 32767, 0, 0, -5, 1, 7]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        assert_eq!(
            peaks(&data, 3),
            Some(vec![(-32768, 32767), (0, 0), (-5, 7)])
        );
    }
    #[test]
    fn very_short_input_covers_every_column() {
        assert_eq!(peaks(&[1, 0], 3), Some(vec![(1, 1); 3]));
    }
    #[test]
    fn rejects_invalid_lengths_and_widths() {
        for (data, width) in [
            (&[][..], 1),
            (&[0][..], 1),
            (&[0, 0][..], 0),
            (&[0, 0][..], 1601),
        ] {
            assert!(peaks(data, width).is_none());
        }
    }
}
