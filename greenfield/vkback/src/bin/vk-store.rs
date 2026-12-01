//! The shader store's tool (vkback shaderstore.rs, shaderdb.rs):
//!
//! `vk-store warm`: translates every shader the store names (recorded pipelines and the `wanted`
//! list) into the translator key's database, with the translate-dir and dxil-probe the run uses
//! (`VKB_TRANSLATE_DIR`, `VKB_DXIL_PROBE`) and the switches it runs with (every one the translator
//! reads, through `translate-dir --fingerprint`): the database's name comes from
//! `shader::cache_folder`, the function the live renderer names it with, and the translations from
//! `Tools::prepare`. Nothing is linked or copied into a run folder: the run reads the same
//! database. Safe beside a running game (shaderdb.rs). Pipelines themselves are made in the run
//! (shaderstore.rs says why). A run folder given after `warm` is ignored (scripts from before
//! 2026-11-28 pass one).
//!
//! `vk-store seed <dir>...`: adds every console shader container found under each `<dir>` (any
//! `containers/` folder below it: old run folders' `vk/containers/`) to the store, and names the
//! shaders those runs translated (`*.meta.json` in any `shader-cache/<folder>/` beside them) in
//! the `wanted` list, so the warm step translates them too.
//!
//! `vk-store import [<cache folder>... | -]`: the store's files from before 2026-11-28
//! (`containers/`, `states/`, `pipelines.jsonl`, `shaders.txt`, `cache/<folder>/`) into the
//! databases. The translations of the named cache folders, of every `tr-*` folder when none is
//! named, of none for `-` (the `loop-*` folders are keyed by a rule no build uses any more). The
//! files stay; what is in the databases already is left alone, so it can be run again.
//!
//! `vk-store stat [--check]`: what the databases hold; with `--check`, SQLite's integrity check.
//!
//! The store is `VKB_SHADER_STORE` or `~/.local/share/victory/shader-store`.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vkback::shader::{Containers, Tools};
use vkback::shaderdb::{self, Db, Kind, Write};
use vkback::shaderstore;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(store) = shaderstore::dir() else {
        eprintln!("vk-store: VKB_SHADER_STORE=0: no store");
        std::process::exit(2);
    };
    let r = match args.first().map(String::as_str) {
        Some("seed") if args.len() > 1 => seed(&store, &args[1..]),
        Some("warm") if args.len() <= 2 => warm(&store),
        Some("import") => import(&store, &args[1..]),
        Some("stat") => stat(&store, args.get(1).is_some_and(|a| a == "--check")),
        _ => {
            eprintln!("usage: vk-store warm | vk-store seed <dir>... | vk-store import [<cache folder>... | -] | vk-store stat [--check]");
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("vk-store: {e}");
        std::process::exit(1);
    }
}

/// A container's file name: `<stage>-<32 hex>.bin`.
fn container_name(name: &str) -> Option<(&str, &str)> {
    let (stage, hash) = name.strip_suffix(".bin")?.split_once('-')?;
    (is_hash(hash) && stage.bytes().all(|b| b.is_ascii_alphanumeric())).then_some((stage, hash))
}

fn is_hash(h: &str) -> bool {
    h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Collects writes and writes them some MB a transaction: a kill loses little, and another
/// process's writes get their turn.
struct Batch {
    db: Db,
    waiting: Vec<Write>,
    bytes: usize,
}

impl Batch {
    fn new(path: &Path, kind: Kind) -> Result<Batch, String> {
        Ok(Batch { db: Db::open(path, kind)?, waiting: vec![], bytes: 0 })
    }

    fn add(&mut self, w: Write, bytes: usize) -> Result<(), String> {
        self.waiting.push(w);
        self.bytes += bytes;
        if self.bytes >= 8 << 20 || self.waiting.len() >= 512 { self.flush() } else { Ok(()) }
    }

    fn flush(&mut self) -> Result<(), String> {
        self.db.write(&self.waiting)?;
        self.waiting.clear();
        self.bytes = 0;
        Ok(())
    }
}

fn seed(store: &Path, dirs: &[String]) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let mut out = Batch::new(&shaderstore::source_path(store), Kind::Source)?;
    let mut stage_of: HashMap<String, String> = out.db.containers()?.into_iter().map(|(st, h, _)| (h, st)).collect();
    let (mut added, mut seen_files) = (0u64, 0u64);
    let mut translated: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let in_containers = name == "containers";
        let in_cache = d.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "shader-cache");
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let fname = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                // Not into a store, translator scratch, or saves (<scratch>/saves/user is the user's).
                if !fname.starts_with('.') && fname != "shader-store" && fname != "saves" && fname != "dxil" && !fname.starts_with("rectgs-") {
                    stack.push(e.path());
                }
                continue;
            }
            if in_containers {
                if let Some((st, h)) = container_name(&fname) {
                    seen_files += 1;
                    if !stage_of.contains_key(h) {
                        if let Ok(code) = std::fs::read(e.path()) {
                            let n = code.len();
                            out.add(Write::Container { stage: st.to_owned(), hash: h.to_owned(), code: Arc::new(code) }, n)?;
                            stage_of.insert(h.to_owned(), st.to_owned());
                            added += 1;
                        }
                    }
                }
            } else if in_cache {
                if let Some(h) = fname.strip_suffix(".meta.json").filter(|h| h.len() == 32) {
                    translated.insert(h.to_owned());
                }
            }
        }
    }
    let have: HashSet<(String, String)> = out.db.wanted()?.into_iter().collect();
    let (mut newly, mut no_container) = (0, 0);
    for h in &translated {
        match stage_of.get(h) {
            Some(st) if !have.contains(&(st.clone(), h.clone())) => {
                out.add(Write::Wanted { stage: st.clone(), hash: h.clone() }, 0)?;
                newly += 1;
            }
            Some(_) => {}
            None => no_container += 1,
        }
    }
    out.flush()?;
    println!(
        "vk-store seed: {seen_files} container files seen, {added} new in the store ({} in all); {} translated shaders found, {newly} new in the wanted list ({} in all, {no_container} without a container); {:.1} s",
        stage_of.len(),
        translated.len(),
        have.len() + newly,
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Where the translations databases are: `VKB_LIVE_CACHE` as the live renderer reads it
/// (vkback-unix), else the store's.
fn db_base(store: &Path) -> PathBuf {
    std::env::var_os("VKB_LIVE_CACHE").map(PathBuf::from).unwrap_or_else(|| shaderstore::db_base(store))
}

fn warm(store: &Path) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let gf = concat!(env!("CARGO_MANIFEST_DIR"));
    let translate_dir: PathBuf = std::env::var_os("VKB_TRANSLATE_DIR").map(Into::into).unwrap_or_else(|| format!("{gf}/translate/target/release/translate-dir{}", std::env::consts::EXE_SUFFIX).into());
    // No default: the live renderer's is a path compiled into vkback-unix; the run scripts pass it.
    let probe = std::env::var_os("VKB_DXIL_PROBE").map(PathBuf::from).ok_or("warm: VKB_DXIL_PROBE not set")?;
    let (folder, _build) = vkback::shader::cache_folder(&translate_dir, &probe).map_err(|e| format!("warm: no shader cache key: {e}"))?;
    let source = shaderstore::source_path(store);
    let db = shaderdb::tr_path(&db_base(store), &folder);
    let tools = Tools::offline(Containers::Store(Some(source.clone())), db.clone(), translate_dir, probe);
    let missing = tools.missing();
    if !missing.is_empty() {
        return Err(format!("warm: {}", missing.join("; ")));
    }
    let swept = tools.sweep_scratch();
    let wanted = shaderstore::wanted_shaders(&source)?;
    let recorded = shaderstore::entries(&source)?.len();
    let containers = shaderdb::with(&source, Kind::Source, |d| d.containers())?;
    tools.mem.containers_known(containers.iter().map(|(st, h, _)| format!("{st}-{h}")));
    let have: Vec<(String, String)> = wanted.iter().filter(|(st, h)| tools.container_written(st, h)).cloned().collect();
    let no_container = wanted.len() - have.len();
    let cached = have.iter().filter(|(st, h)| tools.usable(st, h)).count();
    let ok = tools.prepare(&have);
    let t_translate = t0.elapsed();
    let failed = have.iter().filter(|(st, h)| !tools.usable(st, h)).count();
    println!(
        "vk-store warm: {} shaders wanted ({recorded} pipelines recorded), {no_container} without a container; {cached} already translated in {}, {ok} translated now ({:.1} s), {failed} not translatable; cache entries unusable and made again {}; database reads or writes failed {}; {swept} scratch folders of killed runs removed; {:.1} s in all",
        wanted.len(),
        db.display(),
        t_translate.as_secs_f64(),
        vkback::shader::cache_remade_report(),
        vkback::shader::DB_ERRORS.load(std::sync::atomic::Ordering::Relaxed),
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

fn import(store: &Path, folders: &[String]) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let source = shaderstore::source_path(store);
    let mut out = Batch::new(&source, Kind::Source)?;
    // Containers and states: a file each.
    let known: HashSet<(String, String)> = out.db.containers()?.into_iter().map(|(st, h, _)| (st, h)).collect();
    let (mut containers, mut states, mut unreadable) = (0u64, 0u64, 0u64);
    let mut vertex: HashSet<String> = known.iter().filter(|(st, _)| st == "vertex").map(|(_, h)| h.clone()).collect();
    for e in std::fs::read_dir(store.join("containers")).into_iter().flatten().flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        let Some((st, h)) = container_name(&fname) else { continue };
        if st == "vertex" {
            vertex.insert(h.to_owned());
        }
        if known.contains(&(st.to_owned(), h.to_owned())) {
            continue;
        }
        match std::fs::read(e.path()) {
            // The name is the content's hash: a file that does not match it is not that container.
            Ok(code) if shaderstore::hex(&shaderstore::hash16(&code)) == h => {
                let n = code.len();
                out.add(Write::Container { stage: st.to_owned(), hash: h.to_owned(), code: Arc::new(code) }, n)?;
                containers += 1;
            }
            _ => unreadable += 1,
        }
    }
    let known_states: HashSet<String> = out.db.states()?.into_iter().map(|(h, _)| h).collect();
    for e in std::fs::read_dir(store.join("states")).into_iter().flatten().flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        let Some(h) = fname.strip_suffix(".bin").filter(|h| is_hash(h) && !known_states.contains(*h)) else { continue };
        match std::fs::read(e.path()) {
            Ok(blob) if shaderstore::hex(&shaderstore::hash16(&blob)) == h => {
                let n = blob.len();
                out.add(Write::State { hash: h.to_owned(), blob }, n)?;
                states += 1;
            }
            _ => unreadable += 1,
        }
    }
    let (mut pipelines, mut wanted) = (0u64, 0u64);
    for line in std::fs::read_to_string(store.join("pipelines.jsonl")).unwrap_or_default().lines() {
        if let Some(e) = shaderstore::Entry::parse(line) {
            out.add(Write::Pipeline { key: e.key(), line: e.line() }, line.len())?;
            pipelines += 1;
        }
    }
    for line in std::fs::read_to_string(store.join("shaders.txt")).unwrap_or_default().lines() {
        if let Some((st, h)) = line.trim().split_once('-').filter(|(_, h)| is_hash(h)) {
            out.add(Write::Wanted { stage: st.to_owned(), hash: h.to_owned() }, 0)?;
            wanted += 1;
        }
    }
    out.flush()?;
    println!(
        "vk-store import: {} read: {containers} containers and {states} states new ({unreadable} files unreadable or not their name's content), {pipelines} pipeline lines and {wanted} wanted shaders offered; now {} containers, {} states, {} pipelines, {} wanted; {:.1} s",
        store.display(),
        out.db.count("containers")?,
        out.db.count("states")?,
        out.db.count("pipelines")?,
        out.db.count("wanted")?,
        t0.elapsed().as_secs_f64()
    );
    // Translations: the named cache folders, every tr-* one, or none.
    let cache = store.join("cache");
    let names: Vec<String> = match folders {
        [one] if one == "-" => vec![],
        [] => std::fs::read_dir(&cache).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("tr-")).collect(),
        named => named.to_vec(),
    };
    for folder in names {
        import_translations(&cache.join(&folder), &shaderdb::tr_path(&shaderstore::db_base(store), &folder), &source, &vertex)?;
    }
    Ok(())
}

/// One cache folder of files (`<hash>.meta.json`, `<hash>.spv` or `<hash>.b32.spv`,
/// `dxil/<hash>.dxil`, `rectgs-<tool>/<vs>-<ps>.spv`) into the database `db`. Each entry is checked
/// as the renderer checks it; a vertex shader's meta gets its container's input signature, as a
/// translation made now has it (`shader::checked_meta`).
fn import_translations(dir: &Path, db: &Path, source: &Path, vertex: &HashSet<String>) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let mut out = Batch::new(db, Kind::Translations)?;
    let src = Db::open(source, Kind::Source)?;
    let (mut shaders, mut bad, mut have, mut rect) = (0u64, 0u64, 0u64, 0u64);
    let mut first_bad = None;
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        if let Some(tool) = fname.strip_prefix("rectgs-") {
            for f in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                let Some((vs, ps)) = name.strip_suffix(".spv").and_then(|n| n.split_once('-')) else { continue };
                // Not the stages' temporary files (`<tag>.<pid>.tmp.spv`).
                if !is_hash(vs) || !(is_hash(ps) || ps == "none") {
                    continue;
                }
                match std::fs::read(f.path()).map_err(|e| e.to_string()).and_then(|b| vkback::shader::spirv_words(&b).map(|_| b)) {
                    Ok(b) => {
                        let n = b.len();
                        out.add(Write::RectGs { tool: tool.to_owned(), vs: vs.to_owned(), ps: ps.to_owned(), spirv: Arc::new(b) }, n)?;
                        rect += 1;
                    }
                    Err(_) => bad += 1,
                }
            }
            continue;
        }
        let Some(hash) = fname.strip_suffix(".meta.json").filter(|h| is_hash(h)) else { continue };
        let Ok(meta) = std::fs::read(e.path()) else { continue };
        for (base, spv) in [(0u32, dir.join(format!("{hash}.spv"))), (32, dir.join(format!("{hash}.b32.spv")))] {
            let Ok(spirv) = std::fs::read(&spv) else { continue };
            if out.db.interface(hash, base)?.is_some() {
                have += 1;
                continue;
            }
            let container = if base == 0 && vertex.contains(hash) { src.container("vertex", hash)? } else { None };
            match vkback::shader::checked_meta(&meta, &spirv, container.as_deref()) {
                Ok(meta) => {
                    let dxil = std::fs::read(dir.join("dxil").join(format!("{hash}.dxil"))).ok();
                    let n = meta.len() + spirv.len() + dxil.as_ref().map_or(0, Vec::len);
                    out.add(Write::Shader { hash: hash.to_owned(), base, meta, spirv: Arc::new(spirv), dxil }, n)?;
                    shaders += 1;
                }
                Err(why) => {
                    bad += 1;
                    first_bad.get_or_insert(format!("{hash}: {why}"));
                }
            }
        }
    }
    out.flush()?;
    println!(
        "vk-store import: {} -> {}: {shaders} translations and {rect} rectangle stages offered, {have} already there, {bad} unusable left out{}; now {} translations, {} DXIL, {} rectangle stages; {:.1} s",
        dir.display(),
        db.display(),
        first_bad.map(|b| format!(" (first: {b})")).unwrap_or_default(),
        out.db.count("shaders")?,
        out.db.count("dxil")?,
        out.db.count("rectgs")?,
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

fn stat(store: &Path, check: bool) -> Result<(), String> {
    let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len()) as f64 / (1 << 20) as f64;
    let checked = |d: &Db| if check { d.integrity().map(|r| format!(", integrity check: {r}")) } else { Ok(String::new()) };
    let source = shaderstore::source_path(store);
    if source.exists() {
        let d = Db::open(&source, Kind::Source)?;
        println!("{}: {:.1} MB, {} containers, {} states, {} pipelines, {} wanted{}", source.display(), size(&source), d.count("containers")?, d.count("states")?, d.count("pipelines")?, d.count("wanted")?, checked(&d)?);
    } else {
        println!("{}: not there", source.display());
    }
    let base = db_base(store);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&base).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "sqlite")).collect();
    files.sort();
    for p in files {
        let d = Db::open(&p, Kind::Translations)?;
        println!("{}: {:.1} MB, {} translations, {} DXIL, {} rectangle stages{}", p.display(), size(&p), d.count("shaders")?, d.count("dxil")?, d.count("rectgs")?, checked(&d)?);
    }
    Ok(())
}
