// Zero-dependency ISO/IEC 18004 QR Code encoder (Versions 1..5, Byte mode, ECC Level L).

struct VersionSpec {
    version: usize,
    size: usize,
    total_codewords: usize,
    data_codewords: usize,
    ec_codewords: usize,
    align_pos: Option<usize>,
    remainder_bits: usize,
}

const SPECS: [VersionSpec; 5] = [
    VersionSpec {
        version: 1,
        size: 21,
        total_codewords: 26,
        data_codewords: 19,
        ec_codewords: 7,
        align_pos: None,
        remainder_bits: 0,
    },
    VersionSpec {
        version: 2,
        size: 25,
        total_codewords: 44,
        data_codewords: 34,
        ec_codewords: 10,
        align_pos: Some(18),
        remainder_bits: 7,
    },
    VersionSpec {
        version: 3,
        size: 29,
        total_codewords: 70,
        data_codewords: 55,
        ec_codewords: 15,
        align_pos: Some(22),
        remainder_bits: 7,
    },
    VersionSpec {
        version: 4,
        size: 33,
        total_codewords: 100,
        data_codewords: 80,
        ec_codewords: 20,
        align_pos: Some(26),
        remainder_bits: 7,
    },
    VersionSpec {
        version: 5,
        size: 37,
        total_codewords: 134,
        data_codewords: 108,
        ec_codewords: 26,
        align_pos: Some(30),
        remainder_bits: 7,
    },
];

pub struct QrMatrix {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl QrMatrix {
    pub fn get(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }

    pub fn to_svg(&self, px_size: usize) -> String {
        let quiet = 4usize;
        let dim = self.size + quiet * 2;
        let mut path = String::with_capacity(self.size * self.size * 12);
        for y in 0..self.size {
            for x in 0..self.size {
                if self.get(x, y) {
                    use std::fmt::Write;
                    let _ = write!(path, "M{},{}h1v1h-1z", x + quiet, y + quiet);
                }
            }
        }
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {dim} {dim}\" width=\"{px_size}\" height=\"{px_size}\" shape-rendering=\"crispEdges\"><rect width=\"{dim}\" height=\"{dim}\" fill=\"#ffffff\"/><path d=\"{path}\" fill=\"#0f172a\"/></svg>"
        )
    }

    pub fn to_terminal_blocks(&self) -> String {
        let quiet = 2usize;
        let total = self.size + quiet * 2;
        let is_dark = |x: usize, y: usize| -> bool {
            if x < quiet || y < quiet || x >= quiet + self.size || y >= quiet + self.size {
                false
            } else {
                self.get(x - quiet, y - quiet)
            }
        };
        let mut out = String::new();
        let mut y = 0;
        while y < total {
            for x in 0..total {
                let top = is_dark(x, y);
                let bot = if y + 1 < total { is_dark(x, y + 1) } else { false };
                let ch = match (top, bot) {
                    (false, false) => ' ',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (true, true) => '█',
                };
                out.push(ch);
            }
            out.push('\n');
            y += 2;
        }
        out
    }
}

pub fn encode_qr(text: &str) -> Option<QrMatrix> {
    let bytes = text.as_bytes();
    let spec = SPECS
        .iter()
        .find(|s| bytes.len() + 2 <= s.data_codewords)?;

    let mut bits = BitBuf::new();
    // Mode indicator: 0100 (Byte)
    bits.push_bits(0b0100, 4);
    // Character count indicator (8 bits for versions 1..9)
    bits.push_bits(bytes.len() as u32, 8);
    for &b in bytes {
        bits.push_bits(b as u32, 8);
    }

    let capacity_bits = spec.data_codewords * 8;
    let terminator = (capacity_bits - bits.len()).min(4);
    bits.push_bits(0, terminator);
    while bits.len() % 8 != 0 {
        bits.push_bits(0, 1);
    }

    let mut data_cw = bits.into_bytes();
    let mut pad_toggle = false;
    while data_cw.len() < spec.data_codewords {
        data_cw.push(if pad_toggle { 0x11 } else { 0xEC });
        pad_toggle = !pad_toggle;
    }

    let ec_cw = rs_remainder(&data_cw, spec.ec_codewords);
    let mut all_cw = Vec::with_capacity(spec.total_codewords);
    all_cw.extend_from_slice(&data_cw);
    all_cw.extend_from_slice(&ec_cw);

    let mut stream = Vec::with_capacity(spec.total_codewords * 8 + spec.remainder_bits);
    for cw in all_cw {
        for bit in (0..8).rev() {
            stream.push(((cw >> bit) & 1) == 1);
        }
    }
    for _ in 0..spec.remainder_bits {
        stream.push(false);
    }

    let size = spec.size;
    let mut is_function = vec![false; size * size];
    let mut base = vec![false; size * size];

    place_finder(&mut base, &mut is_function, size, 0, 0);
    place_finder(&mut base, &mut is_function, size, size - 7, 0);
    place_finder(&mut base, &mut is_function, size, 0, size - 7);

    // Timing patterns
    for i in 8..(size - 8) {
        let dark = i % 2 == 0;
        set_fn(&mut base, &mut is_function, size, i, 6, dark);
        set_fn(&mut base, &mut is_function, size, 6, i, dark);
    }

    // Alignment pattern for versions 2..5
    if let Some(pos) = spec.align_pos {
        place_alignment(&mut base, &mut is_function, size, pos, pos);
    }

    // Dark module
    set_fn(&mut base, &mut is_function, size, 8, 4 * spec.version + 9, true);

    // Reserve format areas
    reserve_format_areas(&mut is_function, size);

    // Place data bits in zig-zag order
    place_data_bits(&mut base, &is_function, size, &stream);

    // Evaluate all 8 masks and pick lowest penalty
    let mut best_modules = base.clone();
    let mut best_penalty = u32::MAX;

    for mask in 0..8u8 {
        let mut candidate = base.clone();
        for y in 0..size {
            for x in 0..size {
                if !is_function[y * size + x] && mask_bit(mask, x, y) {
                    candidate[y * size + x] = !candidate[y * size + x];
                }
            }
        }
        write_format_bits(&mut candidate, size, mask);
        let penalty = penalty_score(&candidate, size);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_modules = candidate;
        }
    }

    Some(QrMatrix {
        size,
        modules: best_modules,
    })
}

fn set_fn(grid: &mut [bool], is_fn: &mut [bool], size: usize, x: usize, y: usize, val: bool) {
    grid[y * size + x] = val;
    is_fn[y * size + x] = true;
}

fn place_finder(grid: &mut [bool], is_fn: &mut [bool], size: usize, ox: usize, oy: usize) {
    for dy in -1i32..=7 {
        for dx in -1i32..=7 {
            let x = ox as i32 + dx;
            let y = oy as i32 + dy;
            if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
                continue;
            }
            let dark = if dx < 0 || dx > 6 || dy < 0 || dy > 6 {
                false
            } else {
                let edge = dx == 0 || dx == 6 || dy == 0 || dy == 6;
                let inner = (2..=4).contains(&dx) && (2..=4).contains(&dy);
                edge || inner
            };
            set_fn(grid, is_fn, size, x as usize, y as usize, dark);
        }
    }
}

fn place_alignment(grid: &mut [bool], is_fn: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -2i32..=2 {
        for dx in -2i32..=2 {
            let x = (cx as i32 + dx) as usize;
            let y = (cy as i32 + dy) as usize;
            let dist = dx.abs().max(dy.abs());
            let dark = dist == 2 || dist == 0;
            set_fn(grid, is_fn, size, x, y, dark);
        }
    }
}

fn reserve_format_areas(is_fn: &mut [bool], size: usize) {
    for i in 0..9 {
        if i != 6 {
            is_fn[8 * size + i] = true;
            is_fn[i * size + 8] = true;
        }
    }
    for i in (size - 8)..size {
        is_fn[8 * size + i] = true;
    }
    for i in (size - 7)..size {
        is_fn[i * size + 8] = true;
    }
}

fn place_data_bits(grid: &mut [bool], is_fn: &[bool], size: usize, bits: &[bool]) {
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right = (size - 1) as i32;

    while right > 0 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for col_offset in 0..2 {
                let x = (right - col_offset) as usize;
                if !is_fn[y * size + x] {
                    let bit = bits.get(bit_idx).copied().unwrap_or(false);
                    grid[y * size + x] = bit;
                    bit_idx += 1;
                }
            }
        }
        right -= 2;
        upward = !upward;
    }
}

fn mask_bit(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => ((y / 2) + (x / 3)) % 2 == 0,
        5 => ((x * y) % 2) + ((x * y) % 3) == 0,
        6 => (((x * y) % 2) + ((x * y) % 3)) % 2 == 0,
        _ => (((x + y) % 2) + ((x * y) % 3)) % 2 == 0,
    }
}

pub fn format_bits_ecc_l(mask: u8) -> u16 {
    let data = ((0b01u16) << 3) | (mask as u16 & 0b111);
    let mut rem = data << 10;
    for bit in (10..15).rev() {
        if (rem & (1 << bit)) != 0 {
            rem ^= 0x537 << (bit - 10);
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn write_format_bits(grid: &mut [bool], size: usize, mask: u8) {
    let bits = format_bits_ecc_l(mask);
    for i in 0..15 {
        let dark = ((bits >> i) & 1) == 1;
        // First copy
        if i < 6 {
            grid[i * size + 8] = dark;
        } else if i < 8 {
            grid[(i + 1) * size + 8] = dark;
        } else {
            grid[8 * size + (14 - i)] = dark;
        }
        // Second copy
        if i < 8 {
            grid[8 * size + (size - 1 - i)] = dark;
        } else {
            grid[(size - 15 + i) * size + 8] = dark;
        }
    }
}

fn penalty_score(grid: &[bool], size: usize) -> u32 {
    let mut score = 0u32;

    // Rule 1: 5+ consecutive same color in row or col
    for y in 0..size {
        let mut run_color = grid[y * size];
        let mut run_len = 1u32;
        for x in 1..size {
            let c = grid[y * size + x];
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    score += 3 + (run_len - 5);
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            score += 3 + (run_len - 5);
        }
    }
    for x in 0..size {
        let mut run_color = grid[x];
        let mut run_len = 1u32;
        for y in 1..size {
            let c = grid[y * size + x];
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    score += 3 + (run_len - 5);
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            score += 3 + (run_len - 5);
        }
    }

    // Rule 2: 2x2 blocks
    for y in 0..(size - 1) {
        for x in 0..(size - 1) {
            let c = grid[y * size + x];
            if c == grid[y * size + x + 1]
                && c == grid[(y + 1) * size + x]
                && c == grid[(y + 1) * size + x + 1]
            {
                score += 3;
            }
        }
    }

    // Rule 4: dark ratio
    let dark_count = grid.iter().filter(|&&b| b).count();
    let pct = (dark_count * 100) / (size * size);
    let dev = pct.abs_diff(50) / 5;
    score += (dev as u32) * 10;

    score
}

struct BitBuf {
    data: Vec<u8>,
    bit_len: usize,
}

impl BitBuf {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            bit_len: 0,
        }
    }

    fn len(&self) -> usize {
        self.bit_len
    }

    fn push_bits(&mut self, val: u32, count: usize) {
        for i in (0..count).rev() {
            let bit = ((val >> i) & 1) == 1;
            let byte_idx = self.bit_len / 8;
            if byte_idx == self.data.len() {
                self.data.push(0);
            }
            if bit {
                self.data[byte_idx] |= 1 << (7 - (self.bit_len % 8));
            }
            self.bit_len += 1;
        }
    }

    fn into_bytes(self) -> Vec<u8> {
        self.data
    }
}

fn rs_remainder(data: &[u8], degree: usize) -> Vec<u8> {
    let gen = rs_generator(degree);
    let mut rem = vec![0u8; degree];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[degree - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(gen.iter()) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![1u8];
    let mut root = 1u8;
    for _ in 0..degree {
        let mut next = vec![0u8; poly.len() + 1];
        for (i, &c) in poly.iter().enumerate() {
            next[i] ^= c;
            next[i + 1] ^= gf_mul(c, root);
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    poly.into_iter().skip(1).collect()
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    while b > 0 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    res
}
