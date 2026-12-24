// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Huffman tree construction and block emission, ported from zlib's
//! `trees.c`. Names follow zlib so the two can be read side by side.

use std::sync::LazyLock;

use super::zlibrle::{BitWriter, MAX_MATCH, MIN_MATCH};

const LENGTH_CODES: usize = 29;
const L_CODES: usize = 256 + 1 + LENGTH_CODES;
const D_CODES: usize = 30;
const BL_CODES: usize = 19;
const HEAP_SIZE: usize = 2 * L_CODES + 1;
const MAX_BITS: usize = 15;
const MAX_BL_BITS: usize = 7;
const END_BLOCK: usize = 256;
const REP_3_6: usize = 16;
const REPZ_3_10: usize = 17;
const REPZ_11_138: usize = 18;
/// `lit_bufsize - 1` for memLevel 8: where zlib puts its block boundaries.
const SYMBOLS_PER_BLOCK: usize = (1 << (8 + 6)) - 1;

// Every value narrowed below is an index into a zlib alphabet, a code length
// or a block offset, all far under the target type's range.
#[allow(clippy::cast_possible_truncation)]
const fn narrow8(v: usize) -> u8 {
    v as u8
}

// As `narrow8`.
#[allow(clippy::cast_possible_truncation)]
const fn narrow16(v: usize) -> u16 {
    v as u16
}

// As `narrow8`.
#[allow(clippy::cast_possible_truncation)]
const fn narrow32(v: usize) -> u32 {
    v as u32
}

const EXTRA_LBITS: [u32; LENGTH_CODES] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const EXTRA_DBITS: [u32; D_CODES] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const EXTRA_BLBITS: [u32; BL_CODES] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];
const BL_ORDER: [usize; BL_CODES] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// One tree node. zlib overlays these in unions; they are kept apart here.
#[derive(Clone, Copy, Default)]
struct Node {
    freq: u16,
    code: u16,
    dad: u16,
    len: u16,
}

/// The constant tables zlib builds at start-up.
struct Tables {
    base_length: [usize; LENGTH_CODES],
    base_dist: [usize; D_CODES],
    length_code: [u8; MAX_MATCH - MIN_MATCH + 1],
    dist_code: [u8; 512],
    static_ltree: [Node; L_CODES + 2],
    static_dtree: [Node; D_CODES],
}

static TABLES: LazyLock<Tables> = LazyLock::new(Tables::build);

impl Tables {
    fn build() -> Self {
        let mut t = Tables {
            base_length: [0; LENGTH_CODES],
            base_dist: [0; D_CODES],
            length_code: [0; MAX_MATCH - MIN_MATCH + 1],
            dist_code: [0; 512],
            static_ltree: [Node::default(); L_CODES + 2],
            static_dtree: [Node::default(); D_CODES],
        };

        let mut length = 0;
        for (code, &extra) in EXTRA_LBITS.iter().enumerate().take(LENGTH_CODES - 1) {
            t.base_length[code] = length;
            for _ in 0..1 << extra {
                t.length_code[length] = narrow8(code);
                length += 1;
            }
        }
        // Length 258 has its own code rather than sharing code 28's range.
        t.length_code[length - 1] = narrow8(LENGTH_CODES - 1);

        // Distance codes, split at 256 where the alphabet changes scale.
        let mut dist = 0;
        for (code, &extra) in EXTRA_DBITS.iter().enumerate().take(16) {
            t.base_dist[code] = dist;
            for _ in 0..1 << extra {
                t.dist_code[dist] = narrow8(code);
                dist += 1;
            }
        }
        dist >>= 7;
        for (code, &extra) in EXTRA_DBITS.iter().enumerate().skip(16) {
            t.base_dist[code] = dist << 7;
            for _ in 0..1 << (extra - 7) {
                t.dist_code[256 + dist] = narrow8(code);
                dist += 1;
            }
        }

        let mut bl_count = [0u16; MAX_BITS + 1];
        for (n, node) in t.static_ltree.iter_mut().enumerate() {
            node.len = match n {
                144..=255 => 9,
                256..=279 => 7,
                _ => 8,
            };
            bl_count[usize::from(node.len)] += 1;
        }
        gen_codes(&mut t.static_ltree, L_CODES + 1, &bl_count);
        for (i, node) in t.static_dtree.iter_mut().enumerate() {
            node.len = 5;
            node.code = bi_reverse(narrow16(i), 5);
        }
        t
    }

    fn d_code(&self, dist: usize) -> usize {
        let index = if dist < 256 { dist } else { 256 + (dist >> 7) };
        usize::from(self.dist_code[index])
    }
}

/// Mirror the low `len` bits: deflate sends codes most-significant first.
fn bi_reverse(code: u16, len: u16) -> u16 {
    code.reverse_bits() >> (16 - len)
}

/// Assign the canonical code for each length, pre-reversed.
fn gen_codes(tree: &mut [Node], max_code: usize, bl_count: &[u16; MAX_BITS + 1]) {
    let mut next_code = [0u16; MAX_BITS + 1];
    let mut code = 0u16;
    for bits in 1..=MAX_BITS {
        code = (code + bl_count[bits - 1]) << 1;
        next_code[bits] = code;
    }
    for node in &mut tree[..=max_code] {
        if node.len != 0 {
            let len = usize::from(node.len);
            node.code = bi_reverse(next_code[len], node.len);
            next_code[len] += 1;
        }
    }
}

/// What distinguishes the three trees of a block.
struct Kind<'a> {
    static_tree: Option<&'a [Node]>,
    extra_bits: &'a [u32],
    extra_base: usize,
    elems: usize,
    max_length: usize,
}

/// Scratch state shared by tree construction. The lengths wrap below zero
/// transiently, as zlib's unsigned counters do.
struct Builder {
    bl_count: [u16; MAX_BITS + 1],
    heap: [usize; HEAP_SIZE],
    heap_len: usize,
    heap_max: usize,
    depth: [u8; HEAP_SIZE],
    opt_len: u64,
    static_len: u64,
}

impl Builder {
    /// zlib's heap ordering; the tie-break on depth decides the tree shape.
    fn smaller(&self, tree: &[Node], n: usize, m: usize) -> bool {
        tree[n].freq < tree[m].freq
            || (tree[n].freq == tree[m].freq && self.depth[n] <= self.depth[m])
    }

    fn pqdownheap(&mut self, tree: &[Node], mut k: usize) {
        let v = self.heap[k];
        let mut j = k << 1;
        while j <= self.heap_len {
            if j < self.heap_len && self.smaller(tree, self.heap[j + 1], self.heap[j]) {
                j += 1;
            }
            if self.smaller(tree, v, self.heap[j]) {
                break;
            }
            self.heap[k] = self.heap[j];
            k = j;
            j <<= 1;
        }
        self.heap[k] = v;
    }

    /// Turn the built tree into code lengths, then redistribute any code
    /// longer than the maximum.
    fn gen_bitlen(&mut self, tree: &mut [Node], kind: &Kind<'_>, max_code: usize) {
        let mut overflow = 0i32;
        self.bl_count = [0; MAX_BITS + 1];
        tree[self.heap[self.heap_max]].len = 0;

        for h in self.heap_max + 1..HEAP_SIZE {
            let n = self.heap[h];
            let mut bits = usize::from(tree[usize::from(tree[n].dad)].len) + 1;
            if bits > kind.max_length {
                bits = kind.max_length;
                overflow += 1;
            }
            tree[n].len = narrow16(bits);
            if n > max_code {
                continue;
            }
            self.bl_count[bits] += 1;
            let extra = if n >= kind.extra_base {
                kind.extra_bits[n - kind.extra_base]
            } else {
                0
            };
            let freq = u64::from(tree[n].freq);
            self.opt_len = self
                .opt_len
                .wrapping_add(freq * (u64::from(narrow32(bits)) + u64::from(extra)));
            if let Some(stat) = kind.static_tree {
                self.static_len = self
                    .static_len
                    .wrapping_add(freq * (u64::from(stat[n].len) + u64::from(extra)));
            }
        }
        if overflow == 0 {
            return;
        }

        loop {
            let mut bits = kind.max_length - 1;
            while self.bl_count[bits] == 0 {
                bits -= 1;
            }
            self.bl_count[bits] -= 1;
            self.bl_count[bits + 1] += 2;
            self.bl_count[kind.max_length] -= 1;
            overflow -= 2;
            if overflow <= 0 {
                break;
            }
        }

        let mut h = HEAP_SIZE;
        for bits in (1..=kind.max_length).rev() {
            let mut n = self.bl_count[bits];
            while n != 0 {
                h -= 1;
                let m = self.heap[h];
                if m > max_code {
                    continue;
                }
                if usize::from(tree[m].len) != bits {
                    let delta = u64::from(narrow32(bits)).wrapping_sub(u64::from(tree[m].len));
                    self.opt_len = self
                        .opt_len
                        .wrapping_add(delta.wrapping_mul(u64::from(tree[m].freq)));
                    tree[m].len = narrow16(bits);
                }
                n -= 1;
            }
        }
    }

    /// Build one tree in place and return its largest used code.
    fn build_tree(&mut self, tree: &mut [Node], kind: &Kind<'_>) -> usize {
        let mut max_code = None;
        self.heap_len = 0;
        self.heap_max = HEAP_SIZE;
        for (n, node) in tree[..kind.elems].iter_mut().enumerate() {
            if node.freq != 0 {
                self.heap_len += 1;
                self.heap[self.heap_len] = n;
                max_code = Some(n);
                self.depth[n] = 0;
            } else {
                node.len = 0;
            }
        }

        // A tree needs two codes even when the data used fewer.
        while self.heap_len < 2 {
            self.heap_len += 1;
            let node = match max_code {
                Some(code) if code >= 2 => 0,
                _ => {
                    let next = max_code.map_or(0, |c| c + 1);
                    max_code = Some(next);
                    next
                }
            };
            self.heap[self.heap_len] = node;
            tree[node].freq = 1;
            self.depth[node] = 0;
            self.opt_len = self.opt_len.wrapping_sub(1);
            if let Some(stat) = kind.static_tree {
                self.static_len = self.static_len.wrapping_sub(u64::from(stat[node].len));
            }
        }
        // At least two codes are in the heap, so a maximum exists.
        let max_code = max_code.unwrap_or_default();

        for n in (1..=self.heap_len / 2).rev() {
            self.pqdownheap(tree, n);
        }

        let mut node = kind.elems;
        loop {
            let n = self.heap[1];
            self.heap[1] = self.heap[self.heap_len];
            self.heap_len -= 1;
            self.pqdownheap(tree, 1);
            let m = self.heap[1];

            self.heap_max -= 1;
            self.heap[self.heap_max] = n;
            self.heap_max -= 1;
            self.heap[self.heap_max] = m;

            tree[node].freq = tree[n].freq + tree[m].freq;
            self.depth[node] = self.depth[n].max(self.depth[m]) + 1;
            tree[n].dad = narrow16(node);
            tree[m].dad = narrow16(node);

            self.heap[1] = node;
            node += 1;
            self.pqdownheap(tree, 1);
            if self.heap_len < 2 {
                break;
            }
        }
        self.heap_max -= 1;
        self.heap[self.heap_max] = self.heap[1];

        self.gen_bitlen(tree, kind, max_code);
        gen_codes(tree, max_code, &self.bl_count);
        max_code
    }
}

/// One run of equal code lengths and the run-length codes that describe it,
/// shared by `scan_tree` and `send_tree`.
struct Run {
    curlen: usize,
    count: u32,
    /// Whether the length differs from the previous run's.
    changed: bool,
    min_count: u32,
}

fn for_each_run(tree: &[Node], max_code: usize, mut emit: impl FnMut(Run)) {
    // No length equals this, which ends the last run.
    const GUARD: usize = 0xffff;
    let mut previous = GUARD;
    let mut next = usize::from(tree[0].len);
    let mut count = 0;
    let (mut max_count, mut min_count) = if next == 0 { (138, 3) } else { (7, 4) };
    for n in 0..=max_code {
        let curlen = next;
        next = if n == max_code {
            GUARD
        } else {
            usize::from(tree[n + 1].len)
        };
        count += 1;
        if count < max_count && curlen == next {
            continue;
        }
        emit(Run {
            curlen,
            count,
            changed: curlen != previous,
            min_count,
        });
        count = 0;
        previous = curlen;
        (max_count, min_count) = if next == 0 {
            (138, 3)
        } else if curlen == next {
            (6, 3)
        } else {
            (7, 4)
        };
    }
}

fn scan_tree(bl_tree: &mut [Node], tree: &[Node], max_code: usize) {
    for_each_run(tree, max_code, |run| {
        if run.count < run.min_count {
            bl_tree[run.curlen].freq += narrow16(run.count as usize);
        } else if run.curlen != 0 {
            if run.changed {
                bl_tree[run.curlen].freq += 1;
            }
            bl_tree[REP_3_6].freq += 1;
        } else if run.count <= 10 {
            bl_tree[REPZ_3_10].freq += 1;
        } else {
            bl_tree[REPZ_11_138].freq += 1;
        }
    });
}

fn send_code(w: &mut BitWriter, code: usize, tree: &[Node]) {
    w.send_bits(u32::from(tree[code].code), u32::from(tree[code].len));
}

fn send_tree(w: &mut BitWriter, bl_tree: &[Node], tree: &[Node], max_code: usize) {
    for_each_run(tree, max_code, |run| {
        let mut count = run.count;
        if count < run.min_count {
            for _ in 0..count {
                send_code(w, run.curlen, bl_tree);
            }
        } else if run.curlen != 0 {
            if run.changed {
                send_code(w, run.curlen, bl_tree);
                count -= 1;
            }
            send_code(w, REP_3_6, bl_tree);
            w.send_bits(count - 3, 2);
        } else if count <= 10 {
            send_code(w, REPZ_3_10, bl_tree);
            w.send_bits(count - 3, 3);
        } else {
            send_code(w, REPZ_11_138, bl_tree);
            w.send_bits(count - 11, 7);
        }
    });
}

struct Symbol {
    /// 0 for a literal.
    dist: u16,
    /// The literal byte, or the match length less `MIN_MATCH`.
    len_lit: u16,
}

/// Collects symbols and emits deflate blocks.
pub(super) struct Deflator {
    w: BitWriter,
    dyn_ltree: [Node; HEAP_SIZE],
    dyn_dtree: [Node; 2 * D_CODES + 1],
    bl_tree: [Node; 2 * BL_CODES + 1],
    builder: Builder,
    symbols: Vec<Symbol>,
}

impl Deflator {
    pub(super) fn new(w: BitWriter) -> Self {
        let mut deflator = Self {
            w,
            dyn_ltree: [Node::default(); HEAP_SIZE],
            dyn_dtree: [Node::default(); 2 * D_CODES + 1],
            bl_tree: [Node::default(); 2 * BL_CODES + 1],
            builder: Builder {
                bl_count: [0; MAX_BITS + 1],
                heap: [0; HEAP_SIZE],
                heap_len: 0,
                heap_max: 0,
                depth: [0; HEAP_SIZE],
                opt_len: 0,
                static_len: 0,
            },
            symbols: Vec::with_capacity(SYMBOLS_PER_BLOCK),
        };
        deflator.init_block();
        deflator
    }

    pub(super) fn into_output(self) -> Vec<u8> {
        self.w.out
    }

    fn init_block(&mut self) {
        self.dyn_ltree.fill(Node::default());
        self.dyn_dtree.fill(Node::default());
        self.bl_tree.fill(Node::default());
        self.dyn_ltree[END_BLOCK].freq = 1;
        self.builder.opt_len = 0;
        self.builder.static_len = 0;
        self.symbols.clear();
    }

    /// Record one symbol; true when the block is full. `lc` is the literal, or
    /// the match length less `MIN_MATCH`.
    pub(super) fn tally(&mut self, dist: usize, lc: usize) -> bool {
        self.symbols.push(Symbol {
            dist: narrow16(dist),
            len_lit: narrow16(lc),
        });
        if dist == 0 {
            self.dyn_ltree[lc].freq += 1;
        } else {
            let t = &*TABLES;
            self.dyn_ltree[usize::from(t.length_code[lc]) + 257].freq += 1;
            // The code is looked up for the distance less one.
            self.dyn_dtree[t.d_code(dist - 1)].freq += 1;
        }
        self.symbols.len() == SYMBOLS_PER_BLOCK
    }

    fn compress_block(&mut self, ltree: &[Node], dtree: &[Node]) {
        let t = &*TABLES;
        for s in &self.symbols {
            let lc = usize::from(s.len_lit);
            if s.dist == 0 {
                send_code(&mut self.w, lc, ltree);
                continue;
            }
            let code = usize::from(t.length_code[lc]);
            send_code(&mut self.w, code + 257, ltree);
            if EXTRA_LBITS[code] != 0 {
                let extra = lc - t.base_length[code];
                self.w.send_bits(narrow32(extra), EXTRA_LBITS[code]);
            }
            let dist = usize::from(s.dist) - 1;
            let code = t.d_code(dist);
            send_code(&mut self.w, code, dtree);
            if EXTRA_DBITS[code] != 0 {
                let extra = dist - t.base_dist[code];
                self.w.send_bits(narrow32(extra), EXTRA_DBITS[code]);
            }
        }
        send_code(&mut self.w, END_BLOCK, ltree);
    }

    /// Emit one block, choosing stored, static or dynamic as zlib does.
    pub(super) fn flush_block(&mut self, raw: &[u8], last: bool) {
        let t = &*TABLES;
        let max_lcode = self.builder.build_tree(
            &mut self.dyn_ltree,
            &Kind {
                static_tree: Some(&t.static_ltree),
                extra_bits: &EXTRA_LBITS,
                extra_base: 257,
                elems: L_CODES,
                max_length: MAX_BITS,
            },
        );
        let max_dcode = self.builder.build_tree(
            &mut self.dyn_dtree,
            &Kind {
                static_tree: Some(&t.static_dtree),
                extra_bits: &EXTRA_DBITS,
                extra_base: 0,
                elems: D_CODES,
                max_length: MAX_BITS,
            },
        );

        // The code-length tree, and how much of it must be sent.
        scan_tree(&mut self.bl_tree, &self.dyn_ltree, max_lcode);
        scan_tree(&mut self.bl_tree, &self.dyn_dtree, max_dcode);
        self.builder.build_tree(
            &mut self.bl_tree,
            &Kind {
                static_tree: None,
                extra_bits: &EXTRA_BLBITS,
                extra_base: 0,
                elems: BL_CODES,
                max_length: MAX_BL_BITS,
            },
        );
        let mut max_blindex = BL_CODES - 1;
        while max_blindex >= 3 && self.bl_tree[BL_ORDER[max_blindex]].len == 0 {
            max_blindex -= 1;
        }
        let header = 3 * (u64::from(narrow32(max_blindex)) + 1) + 5 + 5 + 4;
        let opt_len = self.builder.opt_len.wrapping_add(header);

        let static_bytes = self.builder.static_len.wrapping_add(3 + 7) >> 3;
        let opt_bytes = (opt_len.wrapping_add(3 + 7) >> 3).min(static_bytes);
        let last_bit = u32::from(last);

        // A stored block holds at most 64 KiB, and only ever wins far below it.
        let stored = u16::try_from(raw.len())
            .ok()
            .filter(|&n| u64::from(n) + 4 <= opt_bytes);
        if let Some(n) = stored {
            self.w.send_bits(last_bit, 3); // BTYPE 00
            self.w.align();
            self.w.out.extend_from_slice(&n.to_le_bytes());
            self.w.out.extend_from_slice(&(!n).to_le_bytes());
            self.w.out.extend_from_slice(raw);
        } else if static_bytes == opt_bytes {
            self.w.send_bits(last_bit | (1 << 1), 3);
            self.compress_block(&t.static_ltree, &t.static_dtree);
        } else {
            self.w.send_bits(last_bit | (2 << 1), 3);
            self.w.send_bits(narrow32(max_lcode + 1 - 257), 5);
            self.w.send_bits(narrow32(max_dcode), 5);
            self.w.send_bits(narrow32(max_blindex + 1 - 4), 4);
            for &rank in &BL_ORDER[..=max_blindex] {
                self.w.send_bits(u32::from(self.bl_tree[rank].len), 3);
            }
            send_tree(&mut self.w, &self.bl_tree, &self.dyn_ltree, max_lcode);
            send_tree(&mut self.w, &self.bl_tree, &self.dyn_dtree, max_dcode);
            let (ltree, dtree) = (self.dyn_ltree, self.dyn_dtree);
            self.compress_block(&ltree, &dtree);
        }

        self.init_block();
        if last {
            self.w.align();
        }
    }
}

#[cfg(test)]
pub(super) fn d_code_for_test(dist: usize) -> (usize, usize) {
    let index = if dist < 256 { dist } else { 256 + (dist >> 7) };
    (TABLES.d_code(dist), usize::from(TABLES.dist_code[index]))
}
