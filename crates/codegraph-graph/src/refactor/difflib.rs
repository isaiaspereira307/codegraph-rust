// ABOUTME: Port of CPython's `difflib.SequenceMatcher` and `unified_diff`, as much as
// ABOUTME: `apply_refactor` needs to emit byte-identical unified diffs against the CRG.

/// One opcode: how to turn `a[i1..i2]` into `b[j1..j2]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpcodeTag {
    Replace,
    Delete,
    Insert,
    Equal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Opcode {
    pub tag: OpcodeTag,
    pub i1: usize,
    pub i2: usize,
    pub j1: usize,
    pub j2: usize,
}

/// `SequenceMatcher(None, a, b)` with `autojunk=True` (the CRG's defaults;
/// `isjunk` is always `None` here so `bjunk` stays empty).
pub(crate) struct SequenceMatcher {
    a: Vec<String>,
    b: Vec<String>,
    /// For each element of `b`, the indices where it appears; popular
    /// elements are purged when `b` is large (the autojunk heuristic).
    b2j: std::collections::HashMap<String, Vec<usize>>,
    matching_blocks: Option<Vec<(usize, usize, usize)>>,
    opcodes: Option<Vec<Opcode>>,
}

impl SequenceMatcher {
    pub(crate) fn new(a: Vec<String>, b: Vec<String>) -> SequenceMatcher {
        let mut b2j: std::collections::HashMap<String, Vec<usize>> =
            std::collections::HashMap::new();
        for (index, element) in b.iter().enumerate() {
            b2j.entry(element.clone()).or_default().push(index);
        }
        // Purge popular elements that are not junk: elements accounting for
        // more than 1% of a sequence of 200+ (autojunk heuristic).
        let n = b.len();
        if n >= 200 {
            let ntest = n / 100 + 1;
            let popular: Vec<String> = b2j
                .iter()
                .filter(|(_, indices)| indices.len() > ntest)
                .map(|(element, _)| element.clone())
                .collect();
            for element in popular {
                b2j.remove(&element);
            }
        }
        SequenceMatcher {
            a,
            b,
            b2j,
            matching_blocks: None,
            opcodes: None,
        }
    }

    /// `(i, j, k)` such that `a[i..i+k] == b[j..j+k]`, the longest junk-free
    /// match, starting earliest in `a` and then earliest in `b`.
    fn find_longest_match(
        &self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for i in alo..ahi {
            let mut newj2len: std::collections::HashMap<usize, usize> =
                std::collections::HashMap::new();
            if let Some(indices) = self.b2j.get(&self.a[i]) {
                for &j in indices {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    // j-1 underflows at 0; Python's get(-1, 0) misses there too.
                    let k = j
                        .checked_sub(1)
                        .and_then(|previous| j2len.get(&previous).copied())
                        .unwrap_or(0)
                        + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        // `k` can equal `i + 1` (the match spans the region's
                        // head); the subtraction must not see `i - k` first.
                        besti = (i + 1 - k).max(alo);
                        bestj = (j + 1 - k).max(blo);
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        // Extend the best by non-junk elements on each end (`bjunk` is empty
        // without `isjunk`, so only the equality matters).
        while besti > alo && bestj > blo && self.a[besti - 1] == self.b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && self.a[besti + bestsize] == self.b[bestj + bestsize]
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    /// Matching blocks, ascending and non-overlapping, terminated by the
    /// dummy `(len(a), len(b), 0)`.
    fn get_matching_blocks(&mut self) -> Vec<(usize, usize, usize)> {
        if let Some(blocks) = &self.matching_blocks {
            return blocks.clone();
        }
        let (la, lb) = (self.a.len(), self.b.len());
        let mut queue: Vec<(usize, usize, usize, usize)> = vec![(0, la, 0, lb)];
        let mut matching_blocks: Vec<(usize, usize, usize)> = Vec::new();
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.find_longest_match(alo, ahi, blo, bhi);
            if k > 0 {
                matching_blocks.push((i, j, k));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        matching_blocks.sort_unstable();

        // Collapse adjacent equal blocks.
        let (mut i1, mut j1, mut k1) = (0usize, 0usize, 0usize);
        let mut non_adjacent: Vec<(usize, usize, usize)> = Vec::new();
        for (i2, j2, k2) in matching_blocks {
            if i1 + k1 == i2 && j1 + k1 == j2 {
                k1 += k2;
            } else {
                if k1 != 0 {
                    non_adjacent.push((i1, j1, k1));
                }
                (i1, j1, k1) = (i2, j2, k2);
            }
        }
        if k1 != 0 {
            non_adjacent.push((i1, j1, k1));
        }
        non_adjacent.push((la, lb, 0));
        self.matching_blocks = Some(non_adjacent.clone());
        non_adjacent
    }

    fn get_opcodes(&mut self) -> Vec<Opcode> {
        if let Some(opcodes) = &self.opcodes {
            return opcodes.clone();
        }
        let (mut i, mut j) = (0usize, 0usize);
        let mut answer: Vec<Opcode> = Vec::new();
        for (ai, bj, size) in self.get_matching_blocks() {
            // Pump out the diff that changes a[i..ai] into b[j..bj]; the
            // matching block itself follows (an empty gap pushes nothing).
            let tag = if i < ai && j < bj {
                Some(OpcodeTag::Replace)
            } else if i < ai {
                Some(OpcodeTag::Delete)
            } else if j < bj {
                Some(OpcodeTag::Insert)
            } else {
                None
            };
            if let Some(tag) = tag {
                answer.push(Opcode {
                    tag,
                    i1: i,
                    i2: ai,
                    j1: j,
                    j2: bj,
                });
            }
            (i, j) = (ai + size, bj + size);
            // The list of matching blocks is terminated by a size-0 sentinel.
            if size > 0 {
                answer.push(Opcode {
                    tag: OpcodeTag::Equal,
                    i1: ai,
                    i2: i,
                    j1: bj,
                    j2: j,
                });
            }
        }
        self.opcodes = Some(answer.clone());
        answer
    }

    /// Change clusters with up to `n` lines of context between them.
    fn get_grouped_opcodes(&mut self, n: usize) -> Vec<Vec<Opcode>> {
        let mut codes = self.get_opcodes();
        if codes.is_empty() {
            codes = vec![Opcode {
                tag: OpcodeTag::Equal,
                i1: 0,
                i2: 1,
                j1: 0,
                j2: 1,
            }];
        }
        // Fixup leading and trailing groups if they show no changes.
        if codes[0].tag == OpcodeTag::Equal {
            let first = codes[0];
            codes[0] = Opcode {
                tag: OpcodeTag::Equal,
                i1: first.i2.saturating_sub(n).max(first.i1),
                i2: first.i2,
                j1: first.j2.saturating_sub(n).max(first.j1),
                j2: first.j2,
            };
        }
        if let Some(last) = codes.last_mut()
            && last.tag == OpcodeTag::Equal
        {
            last.i2 = last.i2.min(last.i1 + n);
            last.j2 = last.j2.min(last.j1 + n);
        }

        let nn = n + n;
        let mut group: Vec<Opcode> = Vec::new();
        let mut groups: Vec<Vec<Opcode>> = Vec::new();
        for opcode in codes {
            let (tag, mut i1, i2, mut j1, j2) =
                (opcode.tag, opcode.i1, opcode.i2, opcode.j1, opcode.j2);
            // End the current group and start a new one whenever there is a
            // large range with no changes.
            if tag == OpcodeTag::Equal && i2 - i1 > nn {
                group.push(Opcode {
                    tag,
                    i1,
                    i2: i2.min(i1 + n),
                    j1,
                    j2: j2.min(j1 + n),
                });
                groups.push(std::mem::take(&mut group));
                i1 = i1.max(i2.saturating_sub(n));
                j1 = j1.max(j2.saturating_sub(n));
            }
            group.push(Opcode {
                tag,
                i1,
                i2,
                j1,
                j2,
            });
        }
        if !group.is_empty() && !(group.len() == 1 && group[0].tag == OpcodeTag::Equal) {
            groups.push(group);
        }
        groups
    }
}

/// `_format_range_unified`: the `ed`-style range of a hunk.
fn format_range_unified(start: usize, stop: usize) -> String {
    let mut beginning = start + 1;
    let length = stop - start;
    if length == 1 {
        return format!("{beginning}");
    }
    if length == 0 {
        beginning -= 1;
    }
    format!("{beginning},{length}")
}

/// `difflib.unified_diff` with no isjunk, `autojunk=True`, no dates and
/// `lineterm='\n'`, joined into one string. Lines of `a` and `b` carry their
/// own endings (`splitlines(keepends=True)`).
pub(crate) fn unified_diff(
    a: &[String],
    b: &[String],
    fromfile: String,
    tofile: String,
    n: usize,
) -> String {
    let mut matcher = SequenceMatcher::new(a.to_vec(), b.to_vec());
    let mut out = String::new();
    let mut started = false;
    for group in matcher.get_grouped_opcodes(n) {
        if !started {
            started = true;
            out.push_str(&format!("--- {fromfile}\n"));
            out.push_str(&format!("+++ {tofile}\n"));
        }
        let (first, last) = (group[0], group[group.len() - 1]);
        let file1_range = format_range_unified(first.i1, last.i2);
        let file2_range = format_range_unified(first.j1, last.j2);
        out.push_str(&format!("@@ -{file1_range} +{file2_range} @@\n"));
        for opcode in &group {
            match opcode.tag {
                OpcodeTag::Equal => {
                    for line in &a[opcode.i1..opcode.i2] {
                        out.push(' ');
                        out.push_str(line);
                    }
                }
                OpcodeTag::Replace | OpcodeTag::Delete => {
                    for line in &a[opcode.i1..opcode.i2] {
                        out.push('-');
                        out.push_str(line);
                    }
                    if opcode.tag == OpcodeTag::Delete {
                        continue;
                    }
                    for line in &b[opcode.j1..opcode.j2] {
                        out.push('+');
                        out.push_str(line);
                    }
                }
                OpcodeTag::Insert => {
                    for line in &b[opcode.j1..opcode.j2] {
                        out.push('+');
                        out.push_str(line);
                    }
                }
            }
        }
    }
    out
}

/// `splitlines(keepends=True)` for the line sequences difflib works on.
pub(crate) fn lines_with_ends(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            lines.push(text[start..=index].to_string());
            start = index + 1;
        }
    }
    if start < text.len() {
        lines.push(text[start..].to_string());
    }
    lines
}
