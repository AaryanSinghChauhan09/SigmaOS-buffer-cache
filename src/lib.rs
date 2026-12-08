#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-buffer-cache: real kernel page-cache/buffer accounting.
//!
//! Reads `/proc/meminfo` (Buffers, Cached, SReclaimable, Swap*),
//! `/proc/vmstat` (pgpgin/pgpgout, pswpin/pswpout), cgroup v2
//! `memory.stat` (anon/file/kernel), and can write
//! `/proc/sys/vm/drop_caches` (1=dentries+inodes, 2=pagecache,
//! 3=both — needs root, like `sync; echo 3 > drop_caches`).
//!
//! Env override: `SIGMAOS_PROC_ROOT` prefixes proc paths (tests).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn proc_root() -> PathBuf {
    std::env::var("SIGMAOS_PROC_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/proc"))
}

fn meminfo_path() -> PathBuf {
    proc_root().join("meminfo")
}

fn vmstat_path() -> PathBuf {
    proc_root().join("vmstat")
}

fn drop_caches_path() -> PathBuf {
    proc_root().join("sys/vm/drop_caches")
}

/// Parse `Key:  value kB` lines from meminfo → kB map.
pub fn parse_meminfo(text: &str) -> std::collections::BTreeMap<String, u64> {
    let mut map = std::collections::BTreeMap::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let val: u64 = v
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        map.insert(k.trim().to_string(), val);
    }
    map
}

/// Parse `key value` lines from vmstat.
pub fn parse_vmstat(text: &str) -> std::collections::BTreeMap<String, u64> {
    let mut map = std::collections::BTreeMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if let (Some(k), Some(v)) = (it.next(), it.next()) {
            if let Ok(n) = v.parse() {
                map.insert(k.to_string(), n);
            }
        }
    }
    map
}

/// Full memory snapshot (kB unless noted).
#[derive(Debug, Clone, Default)]
pub struct MemInfo {
    /// Raw meminfo map (kB).
    pub fields: std::collections::BTreeMap<String, u64>,
    /// Raw vmstat map.
    pub vmstat: std::collections::BTreeMap<String, u64>,
}

impl MemInfo {
    /// Load from live /proc (or SIGMAOS_PROC_ROOT).
    pub fn load() -> io::Result<Self> {
        Ok(Self {
            fields: parse_meminfo(&fs::read_to_string(meminfo_path())?),
            vmstat: parse_vmstat(&fs::read_to_string(vmstat_path())?),
        })
    }

    fn kb(&self, key: &str) -> u64 {
        self.fields.get(key).copied().unwrap_or(0)
    }

    /// Total RAM kB.
    pub fn total_kb(&self) -> u64 {
        self.kb("MemTotal")
    }

    /// Available kB (MemAvailable preferred, else MemFree+Buffers+Cached).
    pub fn available_kb(&self) -> u64 {
        let avail = self.kb("MemAvailable");
        if avail > 0 {
            avail
        } else {
            self.kb("MemFree") + self.kb("Buffers") + self.kb("Cached")
        }
    }

    /// Buffers kB.
    pub fn buffers_kb(&self) -> u64 {
        self.kb("Buffers")
    }

    /// Page cache kB (Cached minus SwapCached).
    pub fn cached_kb(&self) -> u64 {
        self.kb("Cached").saturating_sub(self.kb("SwapCached"))
    }

    /// SReclaimable kB (slab reclaimable — kernel cache).
    pub fn sreclaimable_kb(&self) -> u64 {
        self.kb("SReclaimable")
    }

    /// Swap total/used kB.
    pub fn swap_total_kb(&self) -> u64 {
        self.kb("SwapTotal")
    }

    /// Swap used kB.
    pub fn swap_used_kb(&self) -> u64 {
        self.kb("SwapTotal").saturating_sub(self.kb("SwapFree"))
    }

    /// Pages swapped in/out (vmstat pswpin/pswpout).
    pub fn pswp(&self) -> (u64, u64) {
        (
            self.vmstat.get("pswpin").copied().unwrap_or(0),
            self.vmstat.get("pswpout").copied().unwrap_or(0),
        )
    }

    /// Pages read from/written to disk (pgpgin/pgpgout).
    pub fn pgpg(&self) -> (u64, u64) {
        (
            self.vmstat.get("pgpgin").copied().unwrap_or(0),
            self.vmstat.get("pgpgout").copied().unwrap_or(0),
        )
    }

    /// Cache-ish total: Buffers + Cached + SReclaimable (kB).
    pub fn cache_total_kb(&self) -> u64 {
        self.buffers_kb() + self.cached_kb() + self.sreclaimable_kb()
    }
}

/// DropCaches level (kernel semantics):
/// 1 = dentries+inodes, 2 = pagecache, 3 = both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropLevel {
    /// Dentries and inodes.
    Dentries,
    /// Page cache.
    PageCache,
    /// Both.
    All,
}

impl DropLevel {
    /// Parse level number or name.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "1" | "dentries" | "inode" => Some(Self::Dentries),
            "2" | "pagecache" | "page-cache" | "pages" => Some(Self::PageCache),
            "3" | "all" => Some(Self::All),
            _ => None,
        }
    }

    /// Kernel value.
    pub fn value(self) -> u8 {
        match self {
            Self::Dentries => 1,
            Self::PageCache => 2,
            Self::All => 3,
        }
    }
}

/// Write level to drop_caches (requires root / CAP_SYS_ADMIN).
pub fn drop_caches(level: DropLevel) -> io::Result<()> {
    fs::write(drop_caches_path(), level.value().to_string())
}

/// Whether drop_caches is writable (root check happens on write anyway).
pub fn drop_caches_exists() -> bool {
    drop_caches_path().exists()
}

/// cgroup v2 memory.stat for a cgroup path (default "." = self).
#[derive(Debug, Clone, Default)]
pub struct CgroupMem {
    /// Raw key→bytes map.
    pub stats: std::collections::BTreeMap<String, u64>,
}

impl CgroupMem {
    /// Load `memory.stat` from `dir` (a cgroup dir containing memory.stat
    /// or memory.current). Tries v2 then v1 names.
    pub fn load(dir: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(dir.join("memory.stat"))
            .or_else(|_| fs::read_to_string(dir.join("memory.stat.local")))?;
        let mut stats = std::collections::BTreeMap::new();
        for line in text.lines() {
            let mut it = line.split_whitespace();
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                if let Ok(n) = v.parse() {
                    stats.insert(k.to_string(), n);
                }
            }
        }
        Ok(Self { stats })
    }

    /// Current memory usage bytes (memory.current preferred).
    pub fn current_bytes(dir: &Path) -> io::Result<u64> {
        fs::read_to_string(dir.join("memory.current"))
            .or_else(|_| fs::read_to_string(dir.join("memory.usage_in_bytes")))?
            .trim()
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// anon/file/kernel bytes (v2 names; 0 when absent).
    pub fn anon_bytes(&self) -> u64 {
        self.stats.get("anon").copied().unwrap_or(0)
    }

    /// file cache bytes.
    pub fn file_bytes(&self) -> u64 {
        self.stats.get("file").copied().unwrap_or(0)
    }

    /// kernel memory bytes.
    pub fn kernel_bytes(&self) -> u64 {
        self.stats.get("kernel").copied().unwrap_or(0)
    }
}

/// Current cgroup v2 root (self cgroup path via /proc/self/cgroup).
pub fn self_cgroup() -> io::Result<PathBuf> {
    let text = fs::read_to_string(proc_root().join("self/cgroup"))?;
    for line in text.lines() {
        // v2: "0::/path"
        if let Some(rest) = line.strip_prefix("0::") {
            return Ok(PathBuf::from("/sys/fs/cgroup").join(rest.trim_start_matches('/')));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no cgroup v2 entry",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn meminfo_parse() {
        let text = "MemTotal:       16384000 kB\nMemFree:         1000000 kB\nBuffers:         500000 kB\nCached:          4000000 kB\nSwapCached:       100000 kB\nSReclaimable:    300000 kB\nSwapTotal:       2000000 kB\nSwapFree:        1500000 kB\n";
        let m = parse_meminfo(text);
        assert_eq!(m["MemTotal"], 16384000);
        assert_eq!(m["SwapCached"], 100000);
    }

    #[test]
    fn vmstat_parse() {
        let m = parse_vmstat("pgpgin 12345\npswpout 678\npgpgout 999\n");
        assert_eq!(m["pgpgin"], 12345);
        assert_eq!(m["pswpout"], 678);
    }

    #[test]
    fn meminfo_accessors() {
        let mut mi = MemInfo::default();
        mi.fields.insert("MemTotal".into(), 16000);
        mi.fields.insert("MemAvailable".into(), 8000);
        mi.fields.insert("Buffers".into(), 500);
        mi.fields.insert("Cached".into(), 4000);
        mi.fields.insert("SwapCached".into(), 500);
        mi.fields.insert("SReclaimable".into(), 300);
        mi.fields.insert("SwapTotal".into(), 2000);
        mi.fields.insert("SwapFree".into(), 500);
        assert_eq!(mi.available_kb(), 8000);
        assert_eq!(mi.cached_kb(), 3500); // Cached - SwapCached
        assert_eq!(mi.swap_used_kb(), 1500);
        assert_eq!(mi.cache_total_kb(), 500 + 3500 + 300);
    }

    #[test]
    fn drop_level_parse() {
        assert_eq!(DropLevel::parse("3"), Some(DropLevel::All));
        assert_eq!(DropLevel::parse("pagecache"), Some(DropLevel::PageCache));
        assert_eq!(DropLevel::parse("bogus"), None);
        assert_eq!(DropLevel::All.value(), 3);
    }

    #[test]
    fn cgroup_parse_fixture() {
        let dir = std::env::temp_dir().join(format!("sigmaos-cg-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("memory.stat"),
            "anon 100\nfile 200\nkernel 50\nkernel_stack 10\n",
        )
        .unwrap();
        fs::write(dir.join("memory.current"), "12345\n").unwrap();
        let cg = CgroupMem::load(&dir).unwrap();
        assert_eq!(cg.anon_bytes(), 100);
        assert_eq!(cg.file_bytes(), 200);
        assert_eq!(CgroupMem::current_bytes(&dir).unwrap(), 12345);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_caches_write_fixture() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("sigmaos-drop-{}", std::process::id()));
        fs::create_dir_all(root.join("sys/vm")).unwrap();
        let f = root.join("sys/vm/drop_caches");
        fs::write(&f, "0\n").unwrap();
        std::env::set_var("SIGMAOS_PROC_ROOT", &root);
        drop_caches(DropLevel::PageCache).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap().trim(), "2");
        drop_caches(DropLevel::All).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap().trim(), "3");
        std::env::remove_var("SIGMAOS_PROC_ROOT");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn live_meminfo_loads() {
        // Serialize with tests that point SIGMAOS_PROC_ROOT at a fixture.
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // on any Linux host /proc/meminfo exists
        if Path::new("/proc/meminfo").exists() {
            let mi = MemInfo::load().unwrap();
            assert!(mi.total_kb() > 0);
        }
    }
}
