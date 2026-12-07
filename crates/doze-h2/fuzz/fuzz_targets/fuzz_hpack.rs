#![no_main]
//! Any bytes, read as header blocks on one connection, without a panic: the table stays within its setting,
//! a list stays within its limit, and what decodes is read back the same from our own encoding of it.

use doze_h2::hpack::{Decoder, Encoder};
use libfuzzer_sys::fuzz_target;

const LIMIT: usize = 16 * 1024;

fuzz_target!(|data: &[u8]| {
    let Some((&table, blocks)) = data.split_first() else {
        return;
    };
    let table = usize::from(table) * 32;
    let mut decoder = Decoder::new(table);
    // Blocks are cut at each 0xfe byte: the cut only has to be something the fuzzer can place.
    for block in blocks.split(|b| *b == 0xfe) {
        let Ok(fields) = decoder.decode(block, LIMIT) else {
            return;
        };
        assert!(decoder.table_size() <= table);
        let listed: usize = fields.iter().map(|f| f.name.len() + f.value.len() + 32).sum();
        assert!(listed <= LIMIT);
        let mut ours = Vec::new();
        Encoder::new().encode(&fields, &mut ours);
        let mut fresh = Decoder::new(0);
        assert_eq!(fresh.decode(&ours, LIMIT).ok(), Some(fields));
        assert_eq!(fresh.table_size(), 0);
    }
});
