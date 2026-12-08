#![forbid(unsafe_code)]
//! SigmaOS-buffer-cache — kernel page-cache/buffer accounting CLI.
//!
//! Commands:
//!   status                     meminfo + vmstat + cgroup summary
//!   caches                     Buffers/Cached/SReclaimable breakdown
//!   io                        pgpgin/pgpgout, pswpin/pswpout
//!   cgroup [dir]               cgroup v2 memory.current + memory.stat
//!   drop <1|2|3|dentries|pagecache|all>   write drop_caches (root)
//!
//! Env: SIGMAOS_PROC_ROOT prefixes /proc paths (tests).

use std::path::PathBuf;
use std::process::ExitCode;

use buffer_cache::{self, CgroupMem, DropLevel, MemInfo};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-buffer-cache: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-buffer-cache <status|caches|io|cgroup|drop> ...");
    ExitCode::from(2)
}

fn mib(kb: u64) -> String {
    format!("{:.1} MiB", kb as f64 / 1024.0)
}

fn gib(bytes: u64) -> String {
    format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "status" => match MemInfo::load() {
            Ok(mi) => {
                println!("MemTotal:      {}", mib(mi.total_kb()));
                println!("MemAvailable:  {}", mib(mi.available_kb()));
                println!("Buffers:       {}", mib(mi.buffers_kb()));
                println!("Cached:        {}", mib(mi.cached_kb()));
                println!("SReclaimable:  {}", mib(mi.sreclaimable_kb()));
                println!("SwapTotal:     {}", mib(mi.swap_total_kb()));
                println!("SwapUsed:      {}", mib(mi.swap_used_kb()));
                println!("cache total:   {}", mib(mi.cache_total_kb()));
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("cannot read meminfo: {e}")),
        },
        "caches" => match MemInfo::load() {
            Ok(mi) => {
                println!("buffers:        {} kB", mi.buffers_kb());
                println!("page cache:     {} kB", mi.cached_kb());
                println!("slab reclaim:   {} kB", mi.sreclaimable_kb());
                println!(
                    "swap cache:     {} kB",
                    mi.fields.get("SwapCached").copied().unwrap_or(0)
                );
                println!("total cache:    {} kB", mi.cache_total_kb());
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("cannot read meminfo: {e}")),
        },
        "io" => match MemInfo::load() {
            Ok(mi) => {
                let (pgin, pgout) = mi.pgpg();
                let (pswpin, pswpout) = mi.pswp();
                println!(
                    "pgpgin:   {pgin} pages ({:.2} GiB)",
                    pgin as f64 * 4096.0 / (1024.0 * 1024.0 * 1024.0)
                );
                println!(
                    "pgpgout:  {pgout} pages ({:.2} GiB)",
                    pgout as f64 * 4096.0 / (1024.0 * 1024.0 * 1024.0)
                );
                println!("pswpin:   {pswpin} pages");
                println!("pswpout:  {pswpout} pages");
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("cannot read vmstat: {e}")),
        },
        "cgroup" => {
            let dir = args
                .get(1)
                .map(PathBuf::from)
                .or_else(|| buffer_cache::self_cgroup().ok())
                .unwrap_or_else(|| PathBuf::from("/sys/fs/cgroup"));
            match (CgroupMem::current_bytes(&dir), CgroupMem::load(&dir)) {
                (Ok(cur), Ok(cg)) => {
                    println!("cgroup: {}", dir.display());
                    println!("memory.current: {} ({})", cur, gib(cur));
                    println!("anon:           {}", gib(cg.anon_bytes()));
                    println!("file:           {}", gib(cg.file_bytes()));
                    println!("kernel:         {}", gib(cg.kernel_bytes()));
                    ExitCode::SUCCESS
                }
                (Err(e), _) | (_, Err(e)) => fail(format!("cgroup read failed: {e}")),
            }
        }
        "drop" => {
            let Some(level_s) = args.get(1) else {
                return usage();
            };
            let Some(level) = DropLevel::parse(level_s) else {
                return fail(format!(
                    "bad level '{level_s}' (want 1|2|3|dentries|pagecache|all)"
                ));
            };
            if !buffer_cache::drop_caches_exists() {
                return fail("drop_caches not present");
            }
            match buffer_cache::drop_caches(level) {
                Ok(()) => {
                    println!("drop_caches <- {}", level.value());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("drop_caches failed (needs root): {e}")),
            }
        }
        _ => usage(),
    }
}
