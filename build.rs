// Embeds the application manifest and icon without needing rc.exe / windres.
//
// The manifest matters more than usual here:
//  * supportedOS (Windows 8+) is REQUIRED for WS_EX_LAYERED on child windows,
//    which is how the meter draws with per-pixel alpha inside the taskbar.
//  * PerMonitorV2 DPI awareness keeps text crisp at 125/150/175/200 %.
use std::path::Path;

const ICON: &str = "src/netmeter.ico";
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest_file("app.manifest").expect("unable to embed manifest");
        embed_icon();
    }
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=build.rs");
}

fn embed_icon() {
    let ico = std::fs::read(ICON).expect("unable to read the icon");
    let (group, images) = read_icon(&ico);
    // MSVC's linker takes .res files, GNU's only object files.
    let (name, bytes) = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => ("icon.res", res_file(&group, &images)),
        _ => ("icon.o", object_file(&group, &images)),
    };
    let out = Path::new(&std::env::var_os("OUT_DIR").unwrap()).join(name);
    std::fs::write(&out, bytes).expect("unable to write the icon");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Splits an .ico into its RT_GROUP_ICON directory and its images (RT_ICON 1, 2, …).
fn read_icon(ico: &[u8]) -> (Vec<u8>, Vec<&[u8]>) {
    let u32_at = |i: usize| u32::from_le_bytes(ico[i..i + 4].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut group = ico[..6].to_vec();
    let mut images = Vec::new();
    for id in 1..=count {
        let entry = 6 + (id as usize - 1) * 16;
        // Same entry, but ending in a resource id instead of a file offset.
        group.extend(&ico[entry..entry + 12]);
        group.extend(id.to_le_bytes());
        let start = u32_at(entry + 12);
        images.push(&ico[start..start + u32_at(entry + 8)]);
    }
    (group, images)
}

fn put(out: &mut Vec<u8>, words: &[u32]) {
    for w in words {
        out.extend(w.to_le_bytes());
    }
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn res_file(group: &[u8], images: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    // Ids are stored as 0xFFFF followed by the number.
    let mut add = |kind: u32, id: u32, data: &[u8]| {
        put(&mut out, &[data.len() as u32, 32, kind << 16 | 0xFFFF, id << 16 | 0xFFFF, 0, 0, 0, 0]);
        out.extend(data);
        pad(&mut out, 4);
    };
    add(0, 0, &[]); // marks a 32-bit .res file
    for (i, image) in images.iter().enumerate() {
        add(RT_ICON, i as u32 + 1, image);
    }
    add(RT_GROUP_ICON, 1, group);
    out
}

/// An x86-64 COFF object holding just a .rsrc section: a tree of type / id / language
/// directories, the data entries it leads to, then the data.
fn object_file(group: &[u8], images: &[&[u8]]) -> Vec<u8> {
    const SUBDIR: u32 = 1 << 31;
    const DIR: usize = 16;
    const ENTRY: usize = 8;
    const DATA: usize = 16;
    let n = images.len();
    let items: Vec<&[u8]> = images.iter().copied().chain([group]).collect();

    let icons = DIR + 2 * ENTRY; // after the root, which lists the two types
    let groups = icons + DIR + n * ENTRY;
    let langs = groups + DIR + ENTRY;
    let entries = langs + items.len() * (DIR + ENTRY);
    let lang = |i: usize| (langs + i * (DIR + ENTRY)) as u32 | SUBDIR;

    let mut rsrc = Vec::new();
    let dir = |out: &mut Vec<u8>, children: &[(u32, u32)]| {
        put(out, &[0, 0, 0, (children.len() as u32) << 16]);
        for &(id, at) in children {
            put(out, &[id, at]);
        }
    };
    dir(&mut rsrc, &[(RT_ICON, icons as u32 | SUBDIR), (RT_GROUP_ICON, groups as u32 | SUBDIR)]);
    dir(&mut rsrc, &(0..n).map(|i| (i as u32 + 1, lang(i))).collect::<Vec<_>>());
    dir(&mut rsrc, &[(1, lang(n))]);
    for i in 0..items.len() {
        dir(&mut rsrc, &[(0, (entries + i * DATA) as u32)]);
    }
    let mut at = (entries + items.len() * DATA).next_multiple_of(8);
    for item in &items {
        put(&mut rsrc, &[at as u32, item.len() as u32, 0, 0]);
        at = (at + item.len()).next_multiple_of(8);
    }
    for item in &items {
        pad(&mut rsrc, 8);
        rsrc.extend(*item);
    }
    pad(&mut rsrc, 8);

    // File header (20 bytes), section header (40), section, relocations, symbols, strings.
    let relocs = 60 + rsrc.len();
    let symbols = relocs + items.len() * 10;
    let mut out = Vec::new();
    put(&mut out, &[0x0001_8664, 0, symbols as u32, 1, 0]);
    out.extend(b".rsrc\0\0\0");
    put(&mut out, &[0, 0, rsrc.len() as u32, 60, relocs as u32, 0, items.len() as u32, 0x4030_0040]);
    out.extend(rsrc);
    for i in 0..items.len() {
        // Each data entry starts with an address relative to the image: ADDR32NB.
        put(&mut out, &[(entries + i * DATA) as u32, 0]);
        out.extend(3u16.to_le_bytes());
    }
    out.extend(b".rsrc\0\0\0");
    put(&mut out, &[0]);
    out.extend([1, 0, 0, 0, 3, 0]); // section 1, no type, static, no aux
    put(&mut out, &[4]); // empty string table
    out
}
