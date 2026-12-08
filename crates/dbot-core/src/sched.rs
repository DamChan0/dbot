use smallvec::SmallVec;

use crate::Slice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleError;

/// Merges slices that share a file (so parallel workers never touch the same file),
/// remaps deps to the merged indexes, drops self/out-of-range deps, and rejects cycles.
pub fn normalize_slices(slices: &mut Vec<Slice>) -> Result<(), CycleError> {
    let n = slices.len();
    // Union-find keyed by smallest index, so each group's root is its first slice.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for i in 0..n {
        for j in i + 1..n {
            if slices[i].files.iter().any(|f| slices[j].files.contains(f)) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a.max(b)] = a.min(b);
            }
        }
    }

    let mut map = vec![0u16; n];
    let mut merged: Vec<Slice> = Vec::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        map[i] = if r == i {
            merged.push(Slice::default());
            (merged.len() - 1) as u16
        } else {
            map[r]
        };
    }
    for (i, s) in std::mem::take(slices).into_iter().enumerate() {
        let me = map[i];
        let dst = &mut merged[me as usize];
        dst.name = if dst.name.is_empty() {
            s.name
        } else {
            format!("{}+{}", dst.name, s.name).into()
        };
        for f in s.files {
            if !dst.files.contains(&f) {
                dst.files.push(f);
            }
        }
        for d in s.deps {
            let Some(&nd) = map.get(d as usize) else {
                continue;
            };
            if nd != me && !dst.deps.contains(&nd) {
                dst.deps.push(nd);
            }
        }
    }

    // Kahn: every slice must become schedulable.
    let mut indeg: Vec<usize> = merged.iter().map(|s| s.deps.len()).collect();
    let mut stack: Vec<usize> = (0..merged.len()).filter(|&i| indeg[i] == 0).collect();
    let mut seen = 0;
    while let Some(i) = stack.pop() {
        seen += 1;
        for (j, s) in merged.iter().enumerate() {
            if s.deps.contains(&(i as u16)) {
                indeg[j] -= 1;
                if indeg[j] == 0 {
                    stack.push(j);
                }
            }
        }
    }
    if seen != merged.len() {
        return Err(CycleError);
    }
    *slices = merged;
    Ok(())
}

/// Slices that may start now: not started, all deps done, within `max` concurrent workers.
pub fn ready(
    slices: &[Slice],
    done: &[bool],
    started: &[bool],
    max: u8,
    out: &mut SmallVec<[u16; 4]>,
) {
    out.clear();
    let mut running = (0..slices.len())
        .filter(|&i| started[i] && !done[i])
        .count();
    for (i, s) in slices.iter().enumerate() {
        if running >= max as usize {
            break;
        }
        if !started[i] && s.deps.iter().all(|&d| done[d as usize]) {
            out.push(i as u16);
            running += 1;
        }
    }
}
