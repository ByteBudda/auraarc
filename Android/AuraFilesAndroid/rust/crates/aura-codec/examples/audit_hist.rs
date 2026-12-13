use aura_codec::block::{
    compress_block_hybr_history_if_smaller, compress_block_hybr_if_smaller_with_hash,
    decompress_block_history,
};
use std::time::Instant;

fn pcm(len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    while v.len() < len {
        phase += 0.017;
        let s = (phase.sin() * 12000.0) as i16 + 3000;
        v.extend_from_slice(&s.to_le_bytes());
    }
    v.truncate(len);
    v
}

fn main() {
    let dir = std::env::temp_dir().join("aura_audit");
    let text = std::fs::read(dir.join("text.bin")).unwrap();
    let chunk = &text[..16 * 1024 * 1024];
    let history = pcm(16 * 1024 * 1024);
    let mut combined = history.clone();
    combined.extend_from_slice(chunk);
    let hash = blake3::hash(chunk);

    let t = Instant::now();
    let with_hist =
        compress_block_hybr_history_if_smaller(&combined, history.len(), 9, hash.as_bytes())
            .unwrap();
    println!(
        "с историей (PCM): {:?}, transform={:?}, {:.1} с",
        with_hist.as_ref().map(|p| p.len()),
        with_hist.as_ref().map(|p| p[5]),
        t.elapsed().as_secs_f64()
    );
    if let Some(ref p) = with_hist {
        println!(
            "  history_len={} ratio={:.2}%",
            u32::from_le_bytes(p[8..12].try_into().unwrap()),
            p.len() as f64 * 100.0 / chunk.len() as f64
        );
        let back = decompress_block_history(p, &history, combined.len()).unwrap();
        assert_eq!(back, chunk);
    }
    let t = Instant::now();
    let solo = compress_block_hybr_if_smaller_with_hash(chunk, 9, hash.as_bytes()).unwrap();
    println!(
        "без истории:      {:?}, transform={:?}, {:.1} с",
        solo.as_ref().map(|p| p.len()),
        solo.as_ref().map(|p| p[5]),
        t.elapsed().as_secs_f64()
    );
    if let Some(ref p) = solo {
        println!(
            "  ratio={:.2}%",
            p.len() as f64 * 100.0 / chunk.len() as f64
        );
    }
}
