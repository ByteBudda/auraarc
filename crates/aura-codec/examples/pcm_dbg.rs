//! Проба дельт на синтетическом PCM: какая энтропия и какой зонд.
fn main() {
    let mut v = Vec::new();
    let mut seed = 0x1234_5678u64;
    let mut rnd = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    for i in 0..(2 * 1024 * 1024 / 2) {
        let t = i as f64;
        let wave = ((t * 0.01).sin() * 8000.0) + ((t * 0.001).sin() * 16000.0);
        let s = wave as i16 + (rnd() % 128) as i16 - 64;
        v.extend_from_slice(&s.to_le_bytes());
    }
    let s = &v[..v.len().min(1 << 20)];
    let ent = |d: &[u8]| {
        let mut h = [0u32; 256];
        for &b in d {
            h[b as usize] += 1;
        }
        let n = d.len() as f64;
        h.iter()
            .filter(|&&c| c > 0)
            .map(|&c| {
                let p = c as f64 / n;
                -p * p.log2()
            })
            .sum::<f64>()
    };
    let e0 = ent(s);
    let byted = |st: usize| {
        let mut d = s.to_vec();
        for i in st..d.len() {
            d[i] = d[i].wrapping_sub(s[i - st]);
        }
        ent(&d)
    };
    let wordd = |st: usize| {
        let mut d = s.to_vec();
        let w = d.len() / st;
        for i in (1..w).rev() {
            let o = i * st;
            if st == 2 {
                let a = u16::from_le_bytes(d[o..o + 2].try_into().unwrap());
                let b = u16::from_le_bytes(s[o - 2..o].try_into().unwrap());
                d[o..o + 2].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
            } else {
                let a = u32::from_le_bytes(d[o..o + st].try_into().unwrap());
                let b = u32::from_le_bytes(s[o - st..o].try_into().unwrap());
                d[o..o + st].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
            }
        }
        ent(&d)
    };
    println!("raw {e0:.3}");
    for st in 1..=4 {
        println!("byte-{st}: {:.3} (gain {:.2})", byted(st), e0 - byted(st));
    }
    for st in [2usize, 4] {
        println!("word-{st}: {:.3} (gain {:.2})", wordd(st), e0 - wordd(st));
    }
    let mut c19 = zstd::bulk::Compressor::new(19).unwrap();
    let base = c19.compress(s).unwrap().len();
    let mut z = |st: usize, word: bool| -> usize {
        let d: Vec<u8> = if word {
            let mut d = s.to_vec();
            let w = d.len() / st;
            for i in (1..w).rev() {
                let o = i * st;
                if st == 2 {
                    let a = u16::from_le_bytes(d[o..o + 2].try_into().unwrap());
                    let b = u16::from_le_bytes(s[o - 2..o].try_into().unwrap());
                    d[o..o + 2].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
                } else {
                    let a = u32::from_le_bytes(d[o..o + st].try_into().unwrap());
                    let b = u32::from_le_bytes(s[o - st..o].try_into().unwrap());
                    d[o..o + st].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
                }
            }
            d
        } else {
            let mut d = s.to_vec();
            for i in st..d.len() {
                d[i] = d[i].wrapping_sub(s[i - st]);
            }
            d
        };
        c19.compress(&d).unwrap().len()
    };
    println!(
        "zstd-19: raw {base}  byte-1 {}  byte-2 {}  word-2 {}  word-4 {}",
        z(1, false),
        z(2, false),
        z(2, true),
        z(4, true)
    );
}
