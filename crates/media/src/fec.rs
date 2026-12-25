//! Forward error correction of one block: any `k` of its shards give back the
//! `k` data shards.
//!
//! The Reed-Solomon code comes from `reed-solomon-simd`. Its shards depend on
//! the number of parity shards, so that number is fixed at [`BLOCK_PARITY`].
//! The sender transmits as many as the losses call for and keeps the next ones
//! for repair requests: a fresh parity shard helps whatever was lost.

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use crate::packet::BLOCK_PARITY;

/// Working memory of the code, kept between calls.
#[derive(Default)]
pub(crate) struct Codec {
    encoder: Option<ReedSolomonEncoder>,
    decoder: Option<ReedSolomonDecoder>,
}

impl std::fmt::Debug for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Codec")
    }
}

impl Codec {
    /// The first `count` parity shards of a block. Fewer or none if the shards
    /// are not of equal, even length.
    pub fn parity(&mut self, data: &[&[u8]], count: usize) -> Vec<Vec<u8>> {
        let len = data.first().map_or(0, |shard| shard.len());
        if count == 0 {
            return Vec::new();
        }
        let encoder = match &mut self.encoder {
            Some(encoder) => encoder
                .reset(data.len(), BLOCK_PARITY, len)
                .map(|()| encoder),
            none => ReedSolomonEncoder::new(data.len(), BLOCK_PARITY, len)
                .map(|encoder| none.insert(encoder)),
        };
        let Ok(encoder) = encoder else {
            return Vec::new();
        };
        for shard in data {
            if encoder.add_original_shard(shard).is_err() {
                return Vec::new();
            }
        }
        encoder.encode().map_or_else(
            |_| Vec::new(),
            |result| result.recovery_iter().take(count).map(Vec::from).collect(),
        )
    }

    /// Fills the gaps in `data` from `parity`. Returns whether it is complete.
    pub fn restore(&mut self, data: &mut [Option<Vec<u8>>], parity: &[(usize, Vec<u8>)]) -> bool {
        let present = data.iter().flatten().count();
        if present == data.len() {
            return true;
        }
        let Some((_, first)) = parity.first() else {
            return false;
        };
        if present + parity.len() < data.len() {
            return false;
        }
        let len = first.len();
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder
                .reset(data.len(), BLOCK_PARITY, len)
                .map(|()| decoder),
            none => ReedSolomonDecoder::new(data.len(), BLOCK_PARITY, len)
                .map(|decoder| none.insert(decoder)),
        };
        let Ok(decoder) = decoder else {
            return false;
        };
        for (index, shard) in data.iter().enumerate() {
            if let Some(shard) = shard
                && decoder.add_original_shard(index, shard).is_err()
            {
                return false;
            }
        }
        for (index, shard) in parity {
            if decoder.add_recovery_shard(*index, shard).is_err() {
                return false;
            }
        }
        let Ok(result) = decoder.decode() else {
            return false;
        };
        for (index, shard) in result.restored_original_iter() {
            if let Some(gap) = data.get_mut(index) {
                *gap = Some(shard.to_vec());
            }
        }
        data.iter().all(Option::is_some)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::packet::BLOCK_DATA;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// Any selection of `k` shards is enough, one fewer is not.
        #[test]
        fn any_k_shards_restore_the_block(
            count in 1usize..=BLOCK_DATA, half in 1usize..40, seed: u64,
        ) {
            let mut state = seed | 1;
            let mut random = move || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state
            };
            let data: Vec<Vec<u8>> = (0..count)
                .map(|_| (0..half * 2).map(|_| random().to_le_bytes()[0]).collect())
                .collect();
            let mut codec = Codec::default();
            let refs: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
            let parity = codec.parity(&refs, BLOCK_PARITY);
            prop_assert_eq!(parity.len(), BLOCK_PARITY);

            let mut order: Vec<usize> = (0..count + BLOCK_PARITY).collect();
            order.sort_by_cached_key(|_| random());
            let mut got = vec![None; count];
            let mut extra = Vec::new();
            for &index in &order[..count] {
                match index.checked_sub(count) {
                    None => got[index] = Some(data[index].clone()),
                    Some(index) => extra.push((index, parity[index].clone())),
                }
            }
            if let Some(kept) = extra.pop() {
                prop_assert!(!codec.restore(&mut got, &extra));
                extra.push(kept);
            }
            prop_assert!(codec.restore(&mut got, &extra));
            prop_assert_eq!(got.into_iter().flatten().collect::<Vec<_>>(), data);
        }
    }

    #[test]
    fn unusable_shards_are_refused() {
        let mut codec = Codec::default();
        assert!(codec.parity(&[], 3).is_empty());
        assert!(codec.parity(&[&[1, 2, 3]], 3).is_empty());
        assert!(codec.parity(&[&[1, 2], &[1, 2, 3, 4]], 3).is_empty());
        let mut data = vec![Some(vec![1, 2]), None];
        assert!(!codec.restore(&mut data, &[(0, vec![1, 2, 3, 4])]));
        assert!(!codec.restore(&mut data, &[(999, vec![1, 2])]));
    }
}
