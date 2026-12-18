//! The video frames, made on the GPU.
//!
//! A captured screen frame (B, G, R, X bytes) goes to the graphics card as it is and comes back as a finished JPEG:
//!  1. `dct`: one workgroup per 8x8 block and colour component. It averages the source pixels that fall in each target pixel (the downscale, none at the
//!     screen's own size), converts to Y, Cb, Cr (4:4:4, so text keeps its colour edges), and runs the forward DCT and the quantisation;
//!  2. `huff`: one invocation per restart interval (a run of MCUs; the DC prediction restarts at each, which is what makes the Huffman coding parallel)
//!     writes the entropy-coded bits with the standard tables, 0xFF stuffing included;
//!  3. `scan` and `compact`: the intervals' byte counts become offsets, and the bytes are gathered into one stream with the RSTn markers between them.
//! The processor only writes the headers (a few hundred bytes) and reads the finished picture back.  Vulkan through wgpu, so it is the same code on
//! NVIDIA, AMD and Intel; a machine with no GPU (or only a software Vulkan device) says so here and the caller makes the same JPEG on the CPU.
//!
//! The pictures are baseline JPEG with restart markers, which every decoder reads (the picture reader on the model's side decodes them on the GPU too).
use std::sync::Arc;

use crate::gpujpeg_tables as tb;

/// at most this many restart intervals in a picture (the `scan` pass handles 4 per invocation of its 256)
const MAX_INTERVALS: u32 = 1024;
/// bytes of a block, as far as the buffers are sized for (a noisy block can need more: the frame is then made on the CPU)
const BLOCK_BYTES: u32 = 160;
/// the first part of the compact stream read back together with the length: nearly always the whole picture
const PREFIX: u64 = 256 * 1024;

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22,
    15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];
const LUMA_Q: [u32; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77,
    24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const CHROMA_Q: [u32; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// Quantisation tables for a quality (libjpeg's scaling of the standard tables), in natural (row by row) order.
fn quant_tables(quality: u8) -> ([u32; 64], [u32; 64]) {
    let q = (quality as u32).clamp(1, 100);
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let f = |b: u32| ((b * scale + 50) / 100).clamp(1, 255);
    (LUMA_Q.map(f), CHROMA_Q.map(f))
}

/// canonical Huffman codes of a table: (code, length) for each symbol
fn huff_codes(counts: &[u8; 16], values: &[u8]) -> Vec<(u32, u32)> {
    let mut out = vec![(0u32, 0u32); 256];
    let mut code = 0u32;
    let mut k = 0usize;
    for len in 1..=16u32 {
        for _ in 0..counts[len as usize - 1] {
            out[values[k] as usize] = (code, len);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    out
}

/// the lookup tables the shaders read: 128 quantisation values (luma, chroma; natural order), then four Huffman tables of 256 entries
/// (DC luma, DC chroma, AC luma, AC chroma), each `length << 16 | code`
fn tables(quality: u8) -> Vec<u32> {
    let (lq, cq) = quant_tables(quality);
    let mut t: Vec<u32> = Vec::with_capacity(128 + 1024);
    t.extend_from_slice(&lq);
    t.extend_from_slice(&cq);
    for (c, v) in [
        (&tb::LUMA_DC_CODE_LENGTHS, &tb::LUMA_DC_VALUES[..]),
        (&tb::CHROMA_DC_CODE_LENGTHS, &tb::CHROMA_DC_VALUES[..]),
        (&tb::LUMA_AC_CODE_LENGTHS, &tb::LUMA_AC_VALUES[..]),
        (&tb::CHROMA_AC_CODE_LENGTHS, &tb::CHROMA_AC_VALUES[..]),
    ] {
        t.extend(huff_codes(c, v).into_iter().map(|(code, len)| (len << 16) | code));
    }
    t
}

fn header(w: u32, h: u32, quality: u8, interval: u32) -> Vec<u8> {
    let (lq, cq) = quant_tables(quality);
    let mut o: Vec<u8> = Vec::with_capacity(700);
    o.extend_from_slice(&[0xFF, 0xD8]);
    // JFIF: tells every decoder the three components are Y, Cb, Cr
    o.extend_from_slice(&[0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0]);
    for (id, q) in [(0u8, &lq), (1u8, &cq)] {
        o.extend_from_slice(&[0xFF, 0xDB, 0, 67, id]);
        o.extend(ZIGZAG.iter().map(|&n| q[n] as u8));
    }
    o.extend_from_slice(&[0xFF, 0xC0, 0, 17, 8, (h >> 8) as u8, h as u8, (w >> 8) as u8, w as u8, 3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    for (class_id, counts, values) in [
        (0x00u8, &tb::LUMA_DC_CODE_LENGTHS, &tb::LUMA_DC_VALUES[..]),
        (0x10, &tb::LUMA_AC_CODE_LENGTHS, &tb::LUMA_AC_VALUES[..]),
        (0x01, &tb::CHROMA_DC_CODE_LENGTHS, &tb::CHROMA_DC_VALUES[..]),
        (0x11, &tb::CHROMA_AC_CODE_LENGTHS, &tb::CHROMA_AC_VALUES[..]),
    ] {
        let len = 2 + 1 + 16 + values.len();
        o.extend_from_slice(&[0xFF, 0xC4, (len >> 8) as u8, len as u8, class_id]);
        o.extend_from_slice(counts);
        o.extend_from_slice(values);
    }
    o.extend_from_slice(&[0xFF, 0xDD, 0, 4, (interval >> 8) as u8, interval as u8]);
    o.extend_from_slice(&[0xFF, 0xDA, 0, 12, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
    o
}

fn shader_source() -> String {
    // natural index -> position in the zigzag order
    let mut zz = [0u32; 64];
    for (pos, &nat) in ZIGZAG.iter().enumerate() {
        zz[nat] = pos as u32;
    }
    // the 8-point DCT matrix: T[u][x] = c(u) / 2 * cos((2x + 1) u pi / 16), c(0) = 1 / sqrt 2
    let mut t = Vec::new();
    for u in 0..8 {
        for x in 0..8 {
            let c = if u == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
            t.push(format!("{:.9}", c / 2.0 * (((2 * x + 1) as f64) * (u as f64) * std::f64::consts::PI / 16.0).cos()));
        }
    }
    let zzs = zz.iter().map(|v| format!("{v}u")).collect::<Vec<_>>().join(", ");
    SHADER.replace("@ZZ@", &zzs).replace("@DCT@", &t.join(", "))
}

const SHADER: &str = r#"
struct P {
    src_w: u32, src_h: u32, stride_words: u32, rgb_order: u32,
    dst_w: u32, dst_h: u32, mcus_x: u32, mcus_y: u32,
    interval: u32, n_int: u32, int_words: u32, out_cap: u32,
}
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read_write> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> tabs: array<u32>;
@group(0) @binding(3) var<storage, read_write> coef: array<i32>;
@group(0) @binding(4) var<storage, read_write> region: array<u32>;
@group(0) @binding(5) var<storage, read_write> info: array<u32>;
@group(0) @binding(6) var<storage, read_write> out: array<atomic<u32>>;

const ZZ = array<u32, 64>(@ZZ@);
const T = array<f32, 64>(@DCT@);
const BAD: u32 = 0xFFFFFFFFu;

var<workgroup> blk: array<f32, 64>;
var<workgroup> tmp: array<f32, 64>;

// the target pixel's colour: the average of the source pixels it covers (one pixel when the sizes agree), as Y - 128, Cb or Cr (also -128)
fn sample(x: u32, y: u32, comp: u32) -> f32 {
    let sx0 = (x * p.src_w) / p.dst_w;
    let sy0 = (y * p.src_h) / p.dst_h;
    let sx1 = clamp(((x + 1u) * p.src_w + p.dst_w - 1u) / p.dst_w, sx0 + 1u, p.src_w);
    let sy1 = clamp(((y + 1u) * p.src_h + p.dst_h - 1u) / p.dst_h, sy0 + 1u, p.src_h);
    var r = 0u; var g = 0u; var b = 0u;
    for (var yy = sy0; yy < sy1; yy++) {
        for (var xx = sx0; xx < sx1; xx++) {
            let w = src[yy * p.stride_words + xx];
            let c0 = w & 255u; let c1 = (w >> 8u) & 255u; let c2 = (w >> 16u) & 255u;
            if (p.rgb_order == 1u) { r += c0; b += c2; } else { r += c2; b += c0; }
            g += c1;
        }
    }
    let n = (sy1 - sy0) * (sx1 - sx0);
    let rf = f32((r + n / 2u) / n);
    let gf = f32((g + n / 2u) / n);
    let bf = f32((b + n / 2u) / n);
    if (comp == 0u) { return 0.299 * rf + 0.587 * gf + 0.114 * bf - 128.0; }
    if (comp == 1u) { return -0.168736 * rf - 0.331264 * gf + 0.5 * bf; }
    return 0.5 * rf - 0.418688 * gf - 0.081312 * bf;
}

@compute @workgroup_size(64)
fn dct(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) t: u32) {
    let total = p.mcus_x * p.mcus_y * 3u;
    let lin = wid.y * nwg.x + wid.x;
    let valid = lin < total;
    let l = min(lin, total - 1u);
    let mcu = l / 3u;
    let comp = l % 3u;
    let r = t / 8u;
    let c = t % 8u;
    // the picture is padded to whole blocks with its own edge pixels
    let x = min((mcu % p.mcus_x) * 8u + c, p.dst_w - 1u);
    let y = min((mcu / p.mcus_x) * 8u + r, p.dst_h - 1u);
    blk[t] = sample(x, y, comp);
    workgroupBarrier();
    var s = 0.0;
    for (var k = 0u; k < 8u; k++) { s += T[c * 8u + k] * blk[r * 8u + k]; }
    tmp[t] = s;
    workgroupBarrier();
    var f = 0.0;
    for (var k = 0u; k < 8u; k++) { f += T[r * 8u + k] * tmp[k * 8u + c]; }
    let q = f32(tabs[select(0u, 64u, comp > 0u) + t]);
    let v = i32(clamp(round(f / q), -1023.0, 1023.0));
    if (valid) { coef[l * 64u + ZZ[t]] = v; }
}

var<private> g_word: u32;
var<private> g_nb: u32;
var<private> g_pos: u32;
var<private> g_acc: u32;
var<private> g_nacc: u32;
var<private> g_base: u32;
var<private> g_cap: u32;
var<private> g_over: u32;
var<private> g_pred: array<i32, 3>;

fn push(b: u32) {
    if (g_pos >= g_cap) { g_over = 1u; return; }
    g_word |= b << (8u * g_nb);
    g_nb++;
    g_pos++;
    if (g_nb == 4u) {
        region[g_base + g_pos / 4u - 1u] = g_word;
        g_word = 0u;
        g_nb = 0u;
    }
}
fn put_byte(b: u32) {
    push(b);
    if (b == 255u) { push(0u); }
}
fn put_bits(code: u32, len: u32) {
    if (len == 0u) { return; }
    g_acc = (g_acc << len) | (code & ((1u << len) - 1u));
    g_nacc += len;
    while (g_nacc >= 8u) {
        g_nacc -= 8u;
        put_byte((g_acc >> g_nacc) & 255u);
    }
    g_acc &= (1u << g_nacc) - 1u;
}
fn bitlen(a: u32) -> u32 { return 32u - countLeadingZeros(a); }
fn put_sym(e: u32) { put_bits(e & 0xFFFFu, e >> 16u); }

fn emit_block(bi: u32, comp: u32) {
    let base = bi * 64u;
    let dc_t = 128u + select(256u, 0u, comp == 0u);
    let ac_t = 128u + select(768u, 512u, comp == 0u);
    let dc = coef[base];
    let diff = dc - g_pred[comp];
    g_pred[comp] = dc;
    let cat = bitlen(u32(abs(diff)));
    put_sym(tabs[dc_t + cat]);
    if (cat > 0u) { put_bits(u32(select(diff, diff - 1, diff < 0)), cat); }
    var run = 0u;
    for (var k = 1u; k < 64u; k++) {
        let v = coef[base + k];
        if (v == 0) { run++; continue; }
        while (run >= 16u) { put_sym(tabs[ac_t + 240u]); run -= 16u; }
        let ac = bitlen(u32(abs(v)));
        put_sym(tabs[ac_t + ((run << 4u) | ac)]);
        put_bits(u32(select(v, v - 1, v < 0)), ac);
        run = 0u;
    }
    if (run > 0u) { put_sym(tabs[ac_t]); }
}

@compute @workgroup_size(64)
fn huff(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= p.n_int) { return; }
    g_base = i * p.int_words;
    g_cap = p.int_words * 4u;
    g_word = 0u; g_nb = 0u; g_pos = 0u; g_acc = 0u; g_nacc = 0u; g_over = 0u;
    g_pred = array<i32, 3>(0, 0, 0);
    let first = i * p.interval;
    let last = min(first + p.interval, p.mcus_x * p.mcus_y);
    for (var m = first; m < last; m++) {
        for (var c = 0u; c < 3u; c++) { emit_block(m * 3u + c, c); }
    }
    if (g_nacc > 0u) { put_bits((1u << (8u - g_nacc)) - 1u, 8u - g_nacc); }
    if (g_nb > 0u) { region[g_base + g_pos / 4u] = g_word; }
    info[2u + i] = select(g_pos, BAD, g_over == 1u);
}

var<workgroup> part: array<u32, 256>;

// offsets of the intervals in the compact stream (each followed by a 2 byte restart marker, except the last), and the total
@compute @workgroup_size(256)
fn scan(@builtin(local_invocation_index) t: u32) {
    var l = array<u32, 4>(0u, 0u, 0u, 0u);
    var s = 0u;
    var bad = 0u;
    for (var j = 0u; j < 4u; j++) {
        let i = t * 4u + j;
        var v = 0u;
        if (i < p.n_int) {
            v = info[2u + i];
            if (v == BAD) { bad = 1u; v = 0u; }
            if (i + 1u < p.n_int) { v += 2u; }
        }
        l[j] = v;
        s += v;
    }
    part[t] = s;
    workgroupBarrier();
    for (var off = 1u; off < 256u; off *= 2u) {
        var add = 0u;
        if (t >= off) { add = part[t - off]; }
        workgroupBarrier();
        part[t] += add;
        workgroupBarrier();
    }
    var a = part[t] - s;
    for (var j = 0u; j < 4u; j++) {
        let i = t * 4u + j;
        if (i < p.n_int) { info[2u + p.n_int + i] = a; }
        a += l[j];
    }
    if (bad == 1u) { info[1] = 1u; }
    if (t == 255u) {
        info[0] = part[255];
        if (part[255] > p.out_cap) { info[1] = 1u; }
    }
}

fn out_byte(pos: u32, b: u32) { atomicOr(&out[pos >> 2u], b << ((pos & 3u) * 8u)); }

@compute @workgroup_size(64)
fn compact(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= p.n_int || info[1] != 0u) { return; }
    let len = info[2u + i];
    let pos = info[2u + p.n_int + i];
    let base = i * p.int_words;
    for (var j = 0u; j < len; j++) {
        out_byte(pos + j, (region[base + (j >> 2u)] >> ((j & 3u) * 8u)) & 255u);
    }
    if (i + 1u < p.n_int) {
        out_byte(pos + len, 255u);
        out_byte(pos + len + 1u, 0xD0u + (i & 7u));
    }
}
"#;

struct Sized {
    key: [u32; 8],
    src: wgpu::Buffer,
    _coef: wgpu::Buffer,
    _region: wgpu::Buffer,
    info: wgpu::Buffer,
    out: wgpu::Buffer,
    readback: wgpu::Buffer,
    group: wgpu::BindGroup,
}

pub struct GpuJpeg {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    pipes: [wgpu::ComputePipeline; 4],
    params: wgpu::Buffer,
    tabs: wgpu::Buffer,
    tabs_quality: u8,
    sized: Option<Sized>,
    /// the name of the graphics card
    pub name: String,
    errors: Arc<std::sync::Mutex<Vec<String>>>,
}

fn bind(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
}

fn bytes_of(v: &[u32]) -> &[u8] {
    bytemuck::cast_slice(v)
}

impl GpuJpeg {
    /// A GPU to make the frames on, or why there is none (no Vulkan, or only a software one: the CPU does that faster).
    pub fn new() -> Result<GpuJpeg, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| format!("no graphics card ({e})"))?;
        let info = adapter.get_info();
        if info.device_type == wgpu::DeviceType::Cpu {
            return Err(format!("only a software graphics device ({})", info.name));
        }
        let have = adapter.limits();
        let mut limits = wgpu::Limits::default();
        limits.max_storage_buffer_binding_size = have.max_storage_buffer_binding_size.min(1 << 29);
        limits.max_buffer_size = have.max_buffer_size.min(1 << 29);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("autumn air video"),
            required_limits: limits,
            ..Default::default()
        }))
        .map_err(|e| format!("cannot use the graphics card {} ({e})", info.name))?;
        let errors: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        {
            let errors = errors.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                let mut l = errors.lock().unwrap();
                if l.len() < 8 {
                    l.push(e.to_string());
                }
            }));
        }
        let entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let st = wgpu::BufferBindingType::Storage { read_only: false };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video layout"),
            entries: &[entry(0, wgpu::BufferBindingType::Uniform), entry(1, st), entry(2, st), entry(3, st), entry(4, st), entry(5, st), entry(6, st)],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("video pipeline layout"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("video jpeg"), source: wgpu::ShaderSource::Wgsl(shader_source().into()) });
        let mk = |name: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pl),
                module: &module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let pipes = [mk("dct"), mk("huff"), mk("scan"), mk("compact")];
        let params = device.create_buffer(&wgpu::BufferDescriptor { label: Some("params"), size: 48, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let tabs = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tables"),
            size: (128 + 1024) * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let g = GpuJpeg { device, queue, layout, pipes, params, tabs, tabs_quality: 0, sized: None, name: format!("{} ({:?})", info.name, info.backend), errors };
        Ok(g)
    }

    fn ensure(&mut self, key: [u32; 8], src_bytes: u64, coef_words: u64, region_words: u64, info_words: u64, out_bytes: u64) {
        if self.sized.as_ref().is_some_and(|s| s.key == key) {
            return;
        }
        let d = &self.device;
        let buf = |label: &str, size: u64, usage: wgpu::BufferUsages| d.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let stor = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let src = buf("frame", src_bytes.next_multiple_of(4), stor);
        let coef = buf("coefficients", coef_words * 4, stor);
        let region = buf("intervals", region_words * 4, stor);
        let info = buf("info", info_words * 4, stor);
        let out = buf("jpeg", out_bytes.next_multiple_of(4), stor);
        let readback = buf("readback", 16 + PREFIX, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video bindings"),
            layout: &self.layout,
            entries: &[bind(0, &self.params), bind(1, &src), bind(2, &self.tabs), bind(3, &coef), bind(4, &region), bind(5, &info), bind(6, &out)],
        });
        self.sized = Some(Sized { key, src, _coef: coef, _region: region, info, out, readback, group });
    }

    fn read_back(&self, buf: &wgpu::Buffer, len: u64) -> Result<Vec<u8>, String> {
        let slice = buf.slice(..len);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("waiting for the graphics card: {e}"))?;
        rx.recv().map_err(|_| "the graphics card did not answer".to_string())?.map_err(|e| format!("reading the picture back: {e}"))?;
        let data = slice.get_mapped_range().map_err(|e| format!("reading the picture back: {e}"))?.to_vec();
        buf.unmap();
        Ok(data)
    }

    /// One JPEG of the frame `src` (`stride` bytes a row, B, G, R, X or R, G, B, X), `tw` x `th` pixels.  `Err` says why this frame must be made another way.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(&mut self, src: &[u8], w: u32, h: u32, stride: u32, rgb_order: bool, tw: u32, th: u32, quality: u8) -> Result<Vec<u8>, String> {
        if w == 0 || h == 0 || tw == 0 || th == 0 || tw > 65535 || th > 65535 {
            return Err("an empty or too large picture".into());
        }
        if stride % 4 != 0 || stride < w * 4 || (src.len() as u64) < stride as u64 * h as u64 {
            return Err("the frame is not 4 bytes a pixel".into());
        }
        let mcus_x = tw.div_ceil(8);
        let mcus_y = th.div_ceil(8);
        let total = mcus_x * mcus_y;
        let interval = total.div_ceil(MAX_INTERVALS).max(16);
        let n_int = total.div_ceil(interval);
        let int_words = (interval * 3 * BLOCK_BYTES + 64).div_ceil(4);
        let out_cap = (tw * th * 3 / 4).max(1 << 20).next_multiple_of(4);
        let src_bytes = stride as u64 * h as u64;
        let quality = quality.clamp(1, 100);
        let key = [total, n_int, int_words, out_cap, (src_bytes >> 2) as u32, 0, 0, 0];
        self.ensure(key, src_bytes, total as u64 * 3 * 64, n_int as u64 * int_words as u64, 2 + 2 * n_int as u64, out_cap as u64 + 4);
        if self.tabs_quality != quality {
            self.queue.write_buffer(&self.tabs, 0, bytes_of(&tables(quality)));
            self.tabs_quality = quality;
        }
        let params = [w, h, stride / 4, rgb_order as u32, tw, th, mcus_x, mcus_y, interval, n_int, int_words, out_cap];
        self.queue.write_buffer(&self.params, 0, bytes_of(&params));
        let s = self.sized.as_ref().unwrap();
        self.queue.write_buffer(&s.src, 0, &src[..src_bytes as usize]);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video frame") });
        enc.clear_buffer(&s.info, 0, None);
        enc.clear_buffer(&s.out, 0, None);
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("video jpeg"), timestamp_writes: None });
            pass.set_bind_group(0, &s.group, &[]);
            let blocks = total * 3;
            let gx = blocks.min(32768);
            let gy = blocks.div_ceil(gx);
            pass.set_pipeline(&self.pipes[0]);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.pipes[1]);
            pass.dispatch_workgroups(n_int.div_ceil(64), 1, 1);
            pass.set_pipeline(&self.pipes[2]);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(&self.pipes[3]);
            pass.dispatch_workgroups(n_int.div_ceil(64), 1, 1);
        }
        let first = PREFIX.min(out_cap as u64);
        enc.copy_buffer_to_buffer(&s.info, 0, &s.readback, 0, 8);
        enc.copy_buffer_to_buffer(&s.out, 0, &s.readback, 16, first);
        self.queue.submit([enc.finish()]);
        let data = self.read_back(&s.readback, 16 + first)?;
        let refused = {
            let mut l = self.errors.lock().unwrap();
            let first = l.first().cloned();
            l.clear();
            first
        };
        if let Some(e) = refused {
            return Err(format!("the graphics card refused the work ({e})"));
        }
        let len = u32::from_le_bytes(data[0..4].try_into().unwrap()) as u64;
        let bad = u32::from_le_bytes(data[4..8].try_into().unwrap());
        if bad != 0 {
            return Err("the picture needs more room than the buffers have".into());
        }
        let mut jpeg = header(tw, th, quality, interval);
        jpeg.reserve(len as usize + 2);
        if len <= first {
            jpeg.extend_from_slice(&data[16..16 + len as usize]);
        } else {
            // a big picture: the rest of the stream, in a second trip
            let size = len.next_multiple_of(4);
            let big = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("readback big"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("video frame, rest") });
            enc.copy_buffer_to_buffer(&s.out, 0, &big, 0, size);
            self.queue.submit([enc.finish()]);
            let all = self.read_back(&big, size)?;
            jpeg.extend_from_slice(&all[..len as usize]);
        }
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        Ok(jpeg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a picture with flat areas, edges, a gradient and some noise
    fn picture(w: u32, h: u32) -> Vec<u8> {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut seed = 12345u32;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (seed >> 28) as i32 - 8;
                let (r, g, b) = match (x / 40 + y / 30) % 4 {
                    0 => (240, 240, 235),
                    1 => ((x * 255 / w) as i32, (y * 255 / h) as i32, 128),
                    2 => (30 + n, 90 + n, 200 + n),
                    _ => (200, 60, 40),
                };
                let o = ((y * w + x) * 4) as usize;
                px[o] = (b + n / 2).clamp(0, 255) as u8; // B
                px[o + 1] = (g + n / 2).clamp(0, 255) as u8;
                px[o + 2] = (r + n / 2).clamp(0, 255) as u8;
                px[o + 3] = 255;
            }
        }
        px
    }

    fn decode(jpeg: &[u8]) -> (Vec<u8>, usize, usize) {
        let mut d = jpeg_decoder::Decoder::new(jpeg);
        let px = d.decode().expect("a JPEG every decoder reads");
        let i = d.info().unwrap();
        (px, i.width as usize, i.height as usize)
    }

    #[test]
    fn gpu_jpeg_decodes_and_matches_the_picture() {
        let mut gpu = match GpuJpeg::new() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("no GPU here, test skipped: {e}");
                return;
            }
        };
        // sizes that are not whole blocks, with and without a downscale, rgb and bgr order
        for (w, h, tw, th, rgb_order) in [(203u32, 117u32, 203u32, 117u32, false), (320, 200, 320, 200, true), (640, 360, 320, 192, false), (1920, 1080, 1920, 1080, false)] {
            let src = picture(w, h);
            let jpeg = gpu.encode(&src, w, h, w * 4, rgb_order, tw, th, 70).expect("encoded");
            let (px, dw, dh) = decode(&jpeg);
            assert_eq!((dw, dh), (tw as usize, th as usize));
            if (w, h) == (tw, th) {
                // the same size: the picture back within what quality 70 loses
                let mut err = 0u64;
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let o = (y * w as usize + x) * 4;
                        let (r, b) = if rgb_order { (src[o], src[o + 2]) } else { (src[o + 2], src[o]) };
                        let d = (y * w as usize + x) * 3;
                        err += (px[d] as i32 - r as i32).unsigned_abs() as u64 + (px[d + 1] as i32 - src[o + 1] as i32).unsigned_abs() as u64 + (px[d + 2] as i32 - b as i32).unsigned_abs() as u64;
                    }
                }
                let mean = err as f64 / (w * h * 3) as f64;
                assert!(mean < 4.0, "{w}x{h}: mean error {mean}");
            }
        }
    }
}
