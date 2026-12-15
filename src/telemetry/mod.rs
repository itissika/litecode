//! Process RSS sampling for the Web status bar.

pub mod latency;

/// Best-effort return of freed heap pages to the OS (glibc `malloc_trim`).
pub fn release_heap_to_os() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `malloc_trim` is only compiled on Linux with glibc,
        // where the symbol is guaranteed to exist. `pad=0` is documented
        // as a safe value that releases all freeable heap memory.
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: `malloc_trim` with `pad=0` is a safe glibc API call
        // that only releases free heap pages to the OS.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

/// Memory footprint of this process in kilobytes (see [`read_rss_kb_for_pid`]
/// for the platform-specific metric).
pub fn read_rss_kb() -> Option<u64> {
    read_rss_kb_for_pid(std::process::id())
}

/// Memory footprint for a process in kilobytes.
///
/// Linux: `VmRSS` from `/proc/<pid>/status`.  
/// Windows: private committed bytes (`GetProcessMemoryInfo` → `PrivateUsage`).
/// The working set is deliberately NOT used: the kernel trims it aggressively,
/// so a process holding ~2.5 GB of commit (e.g. rust-analyzer) can show a
/// ~130 MB working set, hiding real memory pressure from the status bar.
pub fn read_rss_kb_for_pid(pid: u32) -> Option<u64> {
    #[cfg(unix)]
    {
        proc_status_kb_field_for_pid(pid, "VmRSS:")
    }
    #[cfg(windows)]
    {
        windows_private_kb(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        None
    }
}

/// Expand root PIDs to the full set of descendant PIDs (roots included).
///
/// Language servers are frequently launched through wrapper processes
/// (rustup shims, node/nvm wrappers, ...) that spawn the real server as a
/// child and forward stdio. Measuring only the direct child under-reports
/// memory by orders of magnitude, so telemetry sums the whole subtree.
///
/// Unknown/dead roots are kept in the output and simply skipped later by
/// [`sum_rss_kb_for_pids`].
pub fn descendant_pids(roots: &[u32]) -> Vec<u32> {
    let map = process_ppid_map();
    descendants_from_ppid_map(&map, roots)
}

/// Pure BFS over a parent→children map; the visited set bounds the walk and
/// guards against cycles caused by PID reuse.
fn descendants_from_ppid_map(
    map: &std::collections::HashMap<u32, Vec<u32>>,
    roots: &[u32],
) -> Vec<u32> {
    let mut seen: std::collections::HashSet<u32> = roots.iter().copied().collect();
    let mut queue: std::collections::VecDeque<u32> = roots.iter().copied().collect();
    let mut out = Vec::new();
    while let Some(pid) = queue.pop_front() {
        out.push(pid);
        if let Some(children) = map.get(&pid) {
            for &child in children {
                if seen.insert(child) {
                    queue.push_back(child);
                }
            }
        }
    }
    out
}

/// Snapshot of the system process table as a parent→children PID map.
#[cfg(windows)]
fn process_ppid_map() -> std::collections::HashMap<u32, Vec<u32>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut map = std::collections::HashMap::new();
    // SAFETY: Win32 Toolhelp snapshot APIs. The snapshot handle is closed on
    // every path below; iteration stops when Process32NextW returns 0.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return map;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                map.entry(entry.th32ParentProcessID)
                    .or_insert_with(Vec::new)
                    .push(entry.th32ProcessID);
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    map
}

/// Snapshot of the system process table as a parent→children PID map.
#[cfg(unix)]
fn process_ppid_map() -> std::collections::HashMap<u32, Vec<u32>> {
    let mut map = std::collections::HashMap::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return map;
    };
    for entry in dir.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // comm may contain spaces and parens; fields restart after the last ')'.
        // Format: "pid (comm) state ppid ..." → ppid is the 2nd field after ')'.
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let Some(ppid) = rest
            .split_whitespace()
            .nth(1)
            .and_then(|f| f.parse::<u32>().ok())
        else {
            continue;
        };
        map.entry(ppid).or_insert_with(Vec::new).push(pid);
    }
    map
}

#[cfg(not(any(unix, windows)))]
fn process_ppid_map() -> std::collections::HashMap<u32, Vec<u32>> {
    std::collections::HashMap::new()
}

/// Sum of memory footprint for multiple PIDs (dead/unknown PIDs are skipped).
pub fn sum_rss_kb_for_pids(pids: &[u32]) -> Option<u64> {
    if pids.is_empty() {
        return Some(0);
    }
    let mut sum = 0u64;
    let mut any = false;
    for pid in pids {
        if let Some(kb) = read_rss_kb_for_pid(*pid) {
            sum = sum.saturating_add(kb);
            any = true;
        }
    }
    any.then_some(sum)
}

/// Memory breakdown for the status bar (core + embed + lsp + tools/MCP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySample {
    pub core_kb: Option<u64>,
    pub embed_kb: Option<u64>,
    pub lsp_kb: Option<u64>,
    pub tools_kb: Option<u64>,
}

impl MemorySample {
    pub fn total_kb(&self) -> Option<u64> {
        let core = self.core_kb?;
        Some(
            core.saturating_add(self.embed_kb.unwrap_or(0))
                .saturating_add(self.lsp_kb.unwrap_or(0))
                .saturating_add(self.tools_kb.unwrap_or(0)),
        )
    }
}

/// Partition PIDs into disjoint buckets (`embed`, `lsp`, `tools`) excluding `self_pid`.
///
/// `tools_self_pids` (e.g. `engine-daemon` itself) are counted as single PIDs without
/// recursing into their descendants so `embed` / `lsp` / transient children are never
/// double-counted. `tools_tree_pids` (direct `litecode-tools` & external MCP stdio servers)
/// include their full subtrees, minus any PID already claimed by `core`, `embed`, or `lsp`.
fn partition_tracked_pids(
    self_pid: u32,
    map: &std::collections::HashMap<u32, Vec<u32>>,
    embed_pids: &[u32],
    lsp_pids: &[u32],
    tools_self_pids: &[u32],
    tools_tree_pids: &[u32],
) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    use std::collections::HashSet;

    let mut claimed = HashSet::new();
    claimed.insert(self_pid);

    let embed: Vec<u32> = if embed_pids.is_empty() {
        Vec::new()
    } else {
        descendants_from_ppid_map(map, embed_pids)
            .into_iter()
            .filter(|pid| claimed.insert(*pid))
            .collect()
    };

    let lsp: Vec<u32> = if lsp_pids.is_empty() {
        Vec::new()
    } else {
        descendants_from_ppid_map(map, lsp_pids)
            .into_iter()
            .filter(|pid| claimed.insert(*pid))
            .collect()
    };

    let mut tools = Vec::new();
    for &pid in tools_self_pids {
        if pid != 0 && claimed.insert(pid) {
            tools.push(pid);
        }
    }
    if !tools_tree_pids.is_empty() {
        for pid in descendants_from_ppid_map(map, tools_tree_pids) {
            if claimed.insert(pid) {
                tools.push(pid);
            }
        }
    }

    (embed, lsp, tools)
}

pub fn sample_memory(
    embed_pids: &[u32],
    lsp_pids: &[u32],
    tools_self_pids: &[u32],
    tools_tree_pids: &[u32],
) -> MemorySample {
    let core_kb = read_rss_kb();
    if embed_pids.is_empty()
        && lsp_pids.is_empty()
        && tools_self_pids.is_empty()
        && tools_tree_pids.is_empty()
    {
        return MemorySample {
            core_kb,
            embed_kb: Some(0),
            lsp_kb: Some(0),
            tools_kb: Some(0),
        };
    }
    // Take ONE OS process-table snapshot and reuse it across all buckets
    // (avoids calling CreateToolhelp32Snapshot / walking /proc repeatedly per tick).
    let map = process_ppid_map();
    let (embed_tree, lsp_tree, tools_tree) = partition_tracked_pids(
        std::process::id(),
        &map,
        embed_pids,
        lsp_pids,
        tools_self_pids,
        tools_tree_pids,
    );
    let embed_kb = sum_rss_kb_for_pids(&embed_tree);
    let lsp_kb = sum_rss_kb_for_pids(&lsp_tree);
    let tools_kb = sum_rss_kb_for_pids(&tools_tree);
    MemorySample {
        core_kb,
        embed_kb,
        lsp_kb,
        tools_kb,
    }
}

#[cfg(unix)]
fn proc_status_kb_field_for_pid(pid: u32, prefix: &str) -> Option<u64> {
    let path = format!("/proc/{pid}/status");
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find(|l| l.starts_with(prefix))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Private committed memory in KiB (`GetProcessMemoryInfo` on
/// `PROCESS_MEMORY_COUNTERS_EX` → `PrivateUsage`).
#[cfg(windows)]
fn windows_private_kb(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: Win32 process-query APIs; pseudo-handle from GetCurrentProcess
    // must not be ClosedHandle'd; OpenProcess handles are closed below.
    // Child processes: ask for VM_READ as well — some hosts still expect it for
    // GetProcessMemoryInfo even though modern docs allow LIMITED alone.
    unsafe {
        let (handle, owned) = if pid == std::process::id() {
            (GetCurrentProcess(), false)
        } else {
            use windows_sys::Win32::System::Threading::PROCESS_VM_READ;
            let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;
            let h = OpenProcess(access, 0, pid);
            if h.is_null() {
                return None;
            }
            (h, true)
        };

        // Pass the EX struct with its larger cb so the API fills PrivateUsage.
        let mut counters = std::mem::zeroed::<PROCESS_MEMORY_COUNTERS_EX>();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(
            handle,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        );
        if owned {
            CloseHandle(handle);
        }
        if ok == 0 {
            return None;
        }
        Some((counters.PrivateUsage as u64) / 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn total_kb_sums_all_four_buckets() {
        let sample = MemorySample {
            core_kb: Some(100),
            embed_kb: Some(200),
            lsp_kb: Some(300),
            tools_kb: Some(400),
        };
        assert_eq!(sample.total_kb(), Some(1000));
    }

    #[test]
    fn partition_tracked_pids_never_double_counts_embed_or_lsp_under_engine_daemon() {
        // Process tree:
        //   self(1)
        //   engine-daemon(100) -> embed-worker(200) -> onnx-helper(201)
        //                      -> rust-analyzer(300) -> proc-macro(301)
        //                      -> stray-child(105) (should NOT be pulled into tools_self)
        //   mcp-stdio(400)     -> mcp-child(401)
        let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
        map.insert(100, vec![200, 300, 105]);
        map.insert(200, vec![201]);
        map.insert(300, vec![301]);
        map.insert(400, vec![401]);

        let (embed, lsp, tools) = partition_tracked_pids(
            1,
            &map,
            &[200],
            &[300],
            &[100],
            &[400, 1],
        );

        assert_eq!(embed, vec![200, 201]);
        assert_eq!(lsp, vec![300, 301]);
        assert_eq!(tools, vec![100, 400, 401]);
    }
}
