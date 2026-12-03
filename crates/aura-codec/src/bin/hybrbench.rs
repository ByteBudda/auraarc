//! HYBR-стенд (этап 01 дорожной карты v2).
//!
//! Упаковывает каталог в стенд-контейнер HYSD (solid-блоки 32 МиБ,
//! собственный контейнер HYBR), затем проверяет восстановлением с
//! поблочной сверкой BLAKE3 каждого файла.
//!
//!   hybrbench pack <каталог> <выход.hysd> [уровень=9]
//!   hybrbench verify <файл.hysd>

use aura_codec::stand::{pack_dir_fec, verify_file, PackReport, VerifyReport};
use std::sync::Arc;
use std::time::Instant;

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn human_speed(bytes: u64, secs: f64) -> String {
    if secs <= 0.0 {
        return "—".into();
    }
    let mbs = bytes as f64 / (1024.0 * 1024.0) / secs;
    format!("{:.0} МБ/с", mbs)
}

fn print_pack(r: &PackReport) {
    let pct = if r.raw_bytes > 0 {
        r.packed_bytes as f64 / r.raw_bytes as f64 * 100.0
    } else {
        0.0
    };
    println!(
        "Упаковано: {} файлов, {:.1} МиБ → {:.1} МиБ ({:.1}%)",
        r.files,
        mb(r.raw_bytes),
        mb(r.packed_bytes),
        pct
    );
    println!(
        "Блоков: {} по 32 МиБ, время {:.1} с ({})",
        r.blocks,
        r.secs,
        human_speed(r.raw_bytes, r.secs)
    );
    if r.chunks > 0 {
        println!(
            "FastCDC: {} чанков, дедуп {} ({} = {:.1}% исходных)",
            r.chunks,
            r.dup_chunks,
            mb(r.dup_bytes),
            if r.raw_bytes > 0 {
                r.dup_bytes as f64 / r.raw_bytes as f64 * 100.0
            } else {
                0.0
            }
        );
    }
    if r.fec_parity > 0 {
        println!("FEC: чётность {:.1} МиБ", mb(r.fec_parity));
    }
    if r.pf_files > 0 {
        println!("Preflate: {} файлов (журнал + raw)", r.pf_files);
    }
}

fn print_verify(r: &VerifyReport) {
    println!(
        "Проверка: {}/{} файлов OK, BLAKE3 совпал",
        r.files_ok,
        r.files_ok + r.failed.len()
    );
    if r.repaired_blocks > 0 {
        println!("FEC: восстановлено {} блоков", r.repaired_blocks);
    }
    if !r.failed.is_empty() {
        for f in r.failed.iter().take(10) {
            eprintln!("  ПРОВАЛ: {f}");
        }
        if r.failed.len() > 10 {
            eprintln!("  … и ещё {}", r.failed.len() - 10);
        }
    }
    println!("Скорость распаковки: {}", human_speed(r.raw_bytes, r.secs));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("Использование:");
        eprintln!("  hybrbench pack <каталог> <выход.hysd> [уровень=9]");
        eprintln!("  hybrbench verify <файл.hysd>");
        eprintln!("  hybrbench fec <файл> [k=10] [m=4] — бенчмарк Reed-Solomon");
        std::process::exit(2);
    }
    let cmd = args[1].as_str();
    let last = Instant::now();
    match cmd {
        "pack" => {
            if args.len() < 4 {
                eprintln!("Нужен каталог и файл вывода");
                std::process::exit(2);
            }
            let level: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(9);
            let zstd_mode = args.iter().any(|a| a == "--zstd");
            let fec_m: Option<usize> = args
                .iter()
                .position(|a| a == "--fec")
                .and_then(|p| args.get(p + 1))
                .and_then(|s| s.parse().ok())
                .or_else(|| {
                    if args.iter().any(|a| a == "--fec") {
                        Some(8)
                    } else {
                        None
                    }
                });
            if zstd_mode {
                eprintln!("режим: одиночный zstd-поток (для сравнения)");
            } else {
                eprintln!("режим: HYBR Split-LZ (этап 02)");
            }
            let dir = std::path::PathBuf::from(&args[2]);
            let out = std::path::PathBuf::from(&args[3]);
            let dir_disp = dir.display().to_string();
            let prog = |b: u64| {
                eprint!("\rОбработано: {:.0} МиБ…", mb(b));
                let _ = std::io::Write::flush(&mut std::io::stderr());
            };
            match if zstd_mode {
                pack_dir_fec(&dir, &out, level, Arc::new(prog), false, fec_m)
            } else {
                pack_dir_fec(&dir, &out, level, Arc::new(prog), true, fec_m)
            } {
                Ok(r) => {
                    eprintln!();
                    println!("HYBR-стенд · корпус: {dir_disp} · уровень {level}");
                    print_pack(&r);
                    let vf = out.clone();
                    let vprog = |b: u64| {
                        eprint!("\rВосстановлено: {:.0} МиБ…", mb(b));
                        let _ = std::io::Write::flush(&mut std::io::stderr());
                    };
                    match verify_file(&vf, Arc::new(vprog)) {
                        Ok(v) => {
                            eprintln!();
                            print_verify(&v);
                            if !v.failed.is_empty() {
                                std::process::exit(1);
                            }
                        }
                        Err(e) => {
                            eprintln!();
                            eprintln!("Проверка не удалась: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) => {
                    eprintln!();
                    eprintln!("Упаковка не удалась: {e}");
                    std::process::exit(1);
                }
            }
        }
        "verify" => {
            let p = std::path::PathBuf::from(&args[2]);
            let vprog = |b: u64| {
                eprint!("\rВосстановлено: {:.0} МиБ…", mb(b));
                let _ = std::io::Write::flush(&mut std::io::stderr());
            };
            match verify_file(&p, Arc::new(vprog)) {
                Ok(v) => {
                    eprintln!();
                    println!("HYBR-стенд · {}", p.display());
                    print_verify(&v);
                    if !v.failed.is_empty() {
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!();
                    eprintln!("Проверка не удалась: {e}");
                    std::process::exit(1);
                }
            }
        }
        "fec" => {
            // Бенчмарк FEC: кодирование + восстановление до m потерь.
            let path = std::path::PathBuf::from(args.get(2).map(|s| s.as_str()).unwrap_or(""));
            let data = if path.as_os_str().is_empty() {
                eprintln!("Нужен файл данных");
                std::process::exit(2);
            } else {
                std::fs::read(&path).unwrap_or_else(|e| {
                    eprintln!("Не удалось прочитать {}: {e}", path.display());
                    std::process::exit(1);
                })
            };
            let k: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(10);
            let m: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(4);
            let t0 = Instant::now();
            let (shard_len, shards) = match aura_codec::fec::encode(&data, k, m) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("FEC: {e}");
                    std::process::exit(1);
                }
            };
            let enc_secs = t0.elapsed().as_secs_f64();
            let parity_bytes: u64 = shards[k..].iter().map(|s| s.len() as u64).sum();
            println!(
                "FEC k={k} m={m}: {} шардов по {} байт, чётность {:.1} ({:.1}% накладных)",
                shards.len(),
                shard_len,
                mb(parity_bytes),
                parity_bytes as f64 / data.len() as f64 * 100.0
            );
            println!(
                "Кодирование: {:.2} с ({})",
                enc_secs,
                human_speed(data.len() as u64, enc_secs)
            );
            // восстановление: стираем первые m шардов данных, восстанавливаем
            let mut input: Vec<Option<Vec<u8>>> = shards.iter().cloned().map(Some).collect();
            for i in 0..m {
                input[i] = None;
            }
            let t1 = Instant::now();
            let out = aura_codec::fec::decode(shard_len, &input, k, m).unwrap_or_else(|e| {
                eprintln!("FEC: {e}");
                std::process::exit(1);
            });
            let dec_secs = t1.elapsed().as_secs_f64();
            let mut joined = Vec::new();
            for s in &out[..k] {
                joined.extend_from_slice(s);
            }
            joined.truncate(data.len());
            assert_eq!(joined, data, "восстановление разошлось");
            println!(
                "Восстановление {m} шардов: {:.2} с ({}) — BLAKE3-эквивалент OK",
                dec_secs,
                human_speed(data.len() as u64, dec_secs)
            );
        }
        _ => {
            eprintln!("Неизвестная команда: {cmd}");
            std::process::exit(2);
        }
    }
    let _ = last;
}
