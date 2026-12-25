// SPDX-License-Identifier: AGPL-3.0-only
// Copyright 2026 James Horsfall

//! A vector as the store keeps it (the byte form of the two levels).
//!
//! - A fine vector is `dims` numbers of four bytes each, little end first.
//! - A coarse one has the same numbers, one byte each. Its scale is lost, which
//!   does not change an angle. The first 256 of them alone are too few: a fact
//!   that is near by the others is lost.
//!
//! The store compares them itself (`store/src/alike.rs`).

/// The two levels a fact's vector is kept at.
pub const FINE: &str = "fine";
pub const COARSE: &str = "coarse";

/// The levels of a vector of `dims` numbers, with the numbers and the bytes that
/// a row of each must have.
pub fn levels(dims: usize) -> [(&'static str, usize, usize); 2] {
    [(FINE, dims, dims * 4), (COARSE, dims, dims)]
}

/// The numbers of a fine vector, or `None` if the bytes are not `dims` numbers of
/// four bytes.
pub fn floats(bytes: &[u8], dims: i64) -> Option<Vec<f32>> {
    let dims = usize::try_from(dims).ok()?;
    if dims == 0 || dims.checked_mul(4)? != bytes.len() {
        return None;
    }
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect(),
    )
}

/// A vector as the store keeps it.
pub fn bytes_of(numbers: &[f32]) -> Vec<u8> {
    numbers.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// The coarse vector of a fine one: each number divided by the largest of them
/// and multiplied by 127.
pub fn coarse(numbers: &[f32]) -> Vec<u8> {
    let most = numbers.iter().fold(0.0_f32, |most, x| most.max(x.abs()));
    numbers.iter().map(|x| (x / most * 127.0).round() as i8 as u8).collect()
}

/// How alike two vectors are, by the book: the cosine of the angle between them, from
/// -1 to 1. The tests hold the store's answer against it.
#[cfg(test)]
pub fn likeness(question: &[f32], stored: &[f32]) -> Option<f64> {
    let sum = |a: &[f32], b: &[f32]| -> f64 {
        let both = a.iter().zip(b);
        both.map(|(x, y)| f64::from(*x) * f64::from(*y)).sum()
    };
    let lengths = sum(question, question).sqrt() * sum(stored, stored).sqrt();
    let both = sum(question, stored) / lengths;
    (question.len() == stored.len() && both.is_finite()).then_some(both)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn a_vector_comes_back_from_its_bytes_and_wrong_bytes_are_refused() {
        let numbers = [0.5_f32, -2.0, 3.25];
        let bytes = bytes_of(&numbers);
        assert_eq!(bytes.len(), 12);
        assert_eq!(floats(&bytes, 3), Some(numbers.to_vec()));
        assert_eq!(floats(&bytes, 2), None);
        assert_eq!(floats(&bytes, 4), None);
        assert_eq!(floats(&bytes[..11], 3), None);
        assert_eq!(floats(&bytes, -3), None);
        assert_eq!(floats(&[], 0), None);
        assert_eq!(floats(&bytes, i64::MAX), None);
    }

    #[test]
    fn likeness_is_the_cosine() {
        let same = likeness(&[1.0, 2.0, 3.0], &[2.0, 4.0, 6.0]).expect("comparable");
        assert!(close(same, 1.0), "{same}");
        let against = likeness(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]).expect("comparable");
        assert!(close(against, -1.0), "{against}");
        let across = likeness(&[1.0, 0.0], &[0.0, 5.0]).expect("comparable");
        assert!(close(across, 0.0), "{across}");
    }

    #[test]
    fn what_cannot_be_compared_is_none() {
        assert_eq!(likeness(&[3.0, 4.0], &[3.0, 4.0, 0.0]), None);
        assert_eq!(likeness(&[1.0, 2.0], &[]), None);
        assert_eq!(likeness(&[1.0, 2.0], &[0.0, 0.0]), None);
        assert_eq!(likeness(&[1.0, f32::NAN], &[1.0, 2.0]), None);
    }

    #[test]
    fn a_coarse_vector_points_where_the_fine_one_does() {
        let fine: Vec<f32> = (0..768_i16).map(|i| (f32::from(i) * 0.37).sin() * 0.05).collect();
        let short = coarse(&fine);
        assert_eq!(short.len(), fine.len());
        let numbers = |coarse: &[u8]| -> Vec<f32> { coarse.iter().map(|&b| f32::from(b as i8)).collect() };
        let back = numbers(&short);
        assert!(back.iter().all(|x| x.abs() <= 127.0));
        assert!(back.iter().any(|x| close(f64::from(x.abs()), 127.0)));
        let alike = likeness(&fine, &back).expect("comparable");
        assert!(alike > 0.9999, "{alike}");
        assert_eq!(coarse(&[0.5, -1.0]), vec![64, (-127_i8) as u8]);
        // A vector without a direction has none here either, and is left out.
        let none = coarse(&[0.0, 0.0]);
        assert_eq!(numbers(&none), vec![0.0, 0.0]);
        assert_eq!(likeness(&[1.0, 2.0], &[0.0, 0.0]), None);
    }

    #[test]
    fn the_levels_say_how_long_a_row_is() {
        assert_eq!(levels(768), [("fine", 768, 3072), ("coarse", 768, 768)]);
        assert_eq!(levels(2), [("fine", 2, 8), ("coarse", 2, 2)]);
        let numbers = [0.5_f32, -2.0];
        for (level, dims, bytes) in levels(2) {
            let row = if level == FINE {
                bytes_of(&numbers)
            } else {
                coarse(&numbers)
            };
            assert_eq!(row.len(), bytes, "{level}");
            let fine = floats(&row, dims as i64).is_some();
            assert_eq!(fine, level == FINE, "{level}");
        }
    }
}
