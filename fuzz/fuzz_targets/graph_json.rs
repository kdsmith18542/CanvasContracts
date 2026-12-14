#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    canvas_contracts::fuzz::fuzz_graph_json(data);
});
