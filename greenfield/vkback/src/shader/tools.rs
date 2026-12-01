//! The translator's tools over the shader databases: `Tools` (translate, look up, keep) and `Mem`
//! (what a live run knows in memory, so its renderer reads no file). shader.rs has the overview.
use super::*;
use crate::fx::{FxMap, FxSet};
use crate::shaderdb::{self, Kind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

/// The `rect-gs` tool: beside translate-dir, with the platform's executable suffix.
fn rect_gs_path(translate_dir: &Path) -> PathBuf {
    translate_dir.with_file_name(format!("rect-gs{}", std::env::consts::EXE_SUFFIX))
}

/// A lock of `Mem`'s, whatever panicked while holding it: its tables are single inserts and
/// removes, valid whatever happened beside them (as xlate.rs takes its job map).
#[track_caller]
fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    umem::lockwait::lock(m).unwrap_or_else(|e| e.into_inner())
}

/// What a run knows of the databases, in memory: what the renderer asks instead of the disk, and
/// what is not written yet. Filled by the translation threads, the container thread and the
/// writer; no lock of it is held across a file or database call.
#[derive(Default)]
pub struct Mem {
    /// Translated shaders' interfaces (`spirv` empty), by `stem`.
    shaders: Mutex<FxMap<String, Arc<Translated>>>,
    /// Meta of the database rows read at the start (`Tools::preload`) and not asked for yet, by
    /// `stem`: parsed at the first `Tools::ready`, which knows the stage.
    raw: Mutex<FxMap<String, Vec<u8>>>,
    /// SPIR-V translated in this run whose row is not committed yet, by `stem`: a maker reads it
    /// here. Stays when the write was dropped or lost (`shaderdb::Writer::push`).
    code: Mutex<FxMap<String, Arc<Vec<u8>>>>,
    /// Rectangle geometry stages, by `<vs>-<ps>` (a few KB each, some dozens a run).
    rect: Mutex<FxMap<String, Arc<Vec<u32>>>>,
    /// Containers by `<stage>-<hash>`: `None` when the store's database has it, `Some` its bytes
    /// while it does not (not committed yet, or a run without a store).
    containers: Mutex<FxMap<String, Option<Arc<Vec<u8>>>>>,
    /// State blobs handed to the writer in this run.
    states: Mutex<FxSet<[u8; 16]>>,
    /// Interface rows read at the start; rows looked up one by one; shaders translated in this
    /// run; SPIR-V a maker read from the database, and from memory.
    pub preloaded: AtomicU64,
    pub looked_up: AtomicU64,
    pub made: AtomicU64,
    pub code_db: AtomicU64,
    pub code_mem: AtomicU64,
}

impl Mem {
    /// On the writer thread, after `w` is committed: the copy kept for the run goes.
    fn written(&self, w: &Write) {
        match w {
            Write::Shader { hash, base, spirv, .. } => {
                let key = if *base == 0 { hash.clone() } else { format!("{hash}.b{base}") };
                let mut code = lk(&self.code);
                if code.get(&key).is_some_and(|c| Arc::ptr_eq(c, spirv)) {
                    code.remove(&key);
                }
            }
            Write::Container { stage, hash, code } => {
                if let Some(slot) = lk(&self.containers).get_mut(&format!("{stage}-{hash}")) {
                    if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, code)) {
                        *slot = None;
                    }
                }
            }
            _ => {}
        }
    }

    /// The title created a shader with this container: kept if it is not known yet (then
    /// returned, for the writer).
    pub fn container_new(&self, stage: &str, hash: &str, code: Vec<u8>) -> Option<Arc<Vec<u8>>> {
        let mut c = lk(&self.containers);
        let key = format!("{stage}-{hash}");
        if c.contains_key(&key) {
            return None;
        }
        let code = Arc::new(code);
        c.insert(key, Some(code.clone()));
        Some(code)
    }

    /// The store's database has these containers (`<stage>-<hash>`).
    pub fn containers_known(&self, names: impl Iterator<Item = String>) {
        let mut c = lk(&self.containers);
        for n in names {
            c.entry(n).or_insert(None);
        }
    }

    /// Whether state blob `hash` was not seen in this run yet.
    pub fn state_new(&self, hash: [u8; 16]) -> bool {
        lk(&self.states).insert(hash)
    }
}

/// Where console shader containers come from.
#[derive(Clone)]
pub enum Containers {
    /// Files `<stage>-<hash>.bin` in a folder: a frame capture's shaders (vk-replay), tests.
    Dir(PathBuf),
    /// The shader store's database (`None`: a run without a store), and `Mem` for those the title
    /// created in this run that are not written yet.
    Store(Option<PathBuf>),
}

/// Database reads that failed (the file cannot be opened or read), since the start: the shader is
/// then translated as if it were not there.
pub static DB_ERRORS: AtomicU64 = AtomicU64::new(0);
static FIRST_DB_ERROR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn db_error(e: &str) {
    DB_ERRORS.fetch_add(1, Relaxed);
    if FIRST_DB_ERROR.set(e.to_owned()).is_ok() {
        eprintln!("vkback: ERROR shader database not readable: {e} (counted; shaders are translated again)");
    }
}

/// The translator's tools and where their input and output live. Cheap to clone (jobs take one).
#[derive(Clone)]
pub struct Tools(Arc<ToolSet>);

pub struct ToolSet {
    pub containers: Containers,
    /// The translations database of this translator key (`shaderdb::tr_path`).
    pub db: PathBuf,
    /// A folder for the tools' input and output files while they run (they are processes that
    /// read and write files); each call makes its own folder in it and removes it.
    pub scratch: PathBuf,
    pub translate_dir: PathBuf,
    pub probe: PathBuf,
    pub mem: Arc<Mem>,
    /// Live: the thread that writes. `None`: written by the caller (tools, the replayer).
    pub writer: Option<Arc<shaderdb::Writer>>,
}

impl std::ops::Deref for Tools {
    type Target = ToolSet;
    fn deref(&self) -> &ToolSet {
        &self.0
    }
}

/// What may wait for the writer thread before writes are dropped (`shaderdb::Writer::push`):
/// about a thousand translations.
const WRITER_LIMIT: usize = 256 << 20;

/// One translation as the tools made it.
struct Made {
    meta: Vec<u8>,
    spirv: Vec<u8>,
    dxil: Option<Vec<u8>>,
}

/// `spirv_words`' check on a row without reading its SPIR-V: the length
/// (`shaderdb::Interface` says why no more). The words are checked by whoever reads them.
fn looks_whole(len: u64) -> Result<(), String> {
    if len < 20 || len % 4 != 0 {
        return Err(format!("SPIR-V of {len} bytes (cut?)"));
    }
    Ok(())
}

impl Tools {
    /// For a tool or the replayer: reads and writes on the caller's threads.
    pub fn offline(containers: Containers, db: PathBuf, translate_dir: PathBuf, probe: PathBuf) -> Tools {
        let scratch = db.with_file_name("tmp");
        Tools(Arc::new(ToolSet { containers, db, scratch, translate_dir, probe, mem: Arc::default(), writer: None }))
    }

    /// For the live renderer: containers from the store's database `source` (`None`: no store)
    /// and memory, writes through a writer thread started here.
    pub fn live(source: Option<PathBuf>, db: PathBuf, translate_dir: PathBuf, probe: PathBuf) -> Tools {
        let mem: Arc<Mem> = Arc::default();
        let m2 = mem.clone();
        let writer = shaderdb::Writer::start(Some(db.clone()), source.clone(), WRITER_LIMIT, Box::new(move |w| m2.written(w)));
        let scratch = db.with_file_name("tmp");
        Tools(Arc::new(ToolSet { containers: Containers::Store(source), db, scratch, translate_dir, probe, mem, writer: Some(writer) }))
    }

    /// The tool binaries a live run cannot do without, each with why: `translate-dir` and
    /// `dxil-probe` (no shader translates), and `rect-gs` beside translate-dir: without
    /// it every rectangle list quietly draws as triangles, the half-square grid over the screen
    /// (2026-11-27, faces f1: a copied translate-dir without rect-gs). Empty when all are there.
    pub fn missing(&self) -> Vec<String> {
        let rect = rect_gs_path(&self.translate_dir);
        [(&self.translate_dir, "translate-dir (no shader translates)"), (&self.probe, "dxil-probe (no shader translates)"), (&rect, "rect-gs beside translate-dir (rectangle lists would draw as triangles: the half-square grid; copy rect-gs with translate-dir)")]
            .into_iter()
            .filter(|(p, _)| !p.is_file())
            .map(|(p, why)| format!("{} missing: {why}", p.display()))
            .collect()
    }

    /// A new folder of this call's own in the scratch folder: two threads may make one shader,
    /// and a folder a killed run left must not be read as this call's output.
    fn scratch_new(&self, what: &str) -> Result<PathBuf, String> {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = self.scratch.join(format!("{}-{}-{what}", std::process::id(), N.fetch_add(1, Relaxed)));
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        Ok(d)
    }

    /// Removes the scratch folders of processes that are gone (a killed run's): how many.
    pub fn sweep_scratch(&self) -> usize {
        let mut n = 0;
        for e in std::fs::read_dir(&self.scratch).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let pid = name.split('-').next().and_then(|p| p.parse::<u32>().ok());
            if pid.is_some_and(|p| !umem::os::process_alive(p)) && std::fs::remove_dir_all(e.path()).is_ok() {
                n += 1;
            }
        }
        n
    }

    fn path_of(&self, kind: Kind) -> Option<&Path> {
        match (kind, &self.containers) {
            (Kind::Translations, _) => Some(&self.db),
            (Kind::Source, Containers::Store(Some(p))) => Some(p),
            (Kind::Source, _) => None,
        }
    }

    /// Writes `batch` on this thread, a transaction per database.
    fn write_now(&self, batch: &[Write]) -> Result<(), String> {
        for kind in [Kind::Source, Kind::Translations] {
            let part: Vec<&Write> = batch.iter().filter(|w| w.kind() == kind).collect();
            if part.is_empty() {
                continue;
            }
            let path = self.path_of(kind).ok_or_else(|| format!("no {kind:?} database"))?;
            shaderdb::with(path, kind, |d| d.write(part.iter().copied()))?;
        }
        Ok(())
    }

    /// Writes `w`: handed to the writer thread (live; dropped and counted there when it is
    /// behind), else written here.
    pub fn store(&self, w: Write) -> Result<(), String> {
        match &self.writer {
            Some(writer) => {
                writer.push(w);
                Ok(())
            }
            None => self.write_now(std::slice::from_ref(&w)),
        }
    }

    /// A shader's container. Live: from memory, else a database read: on a translation thread.
    pub fn container(&self, stage: &str, hash: &str) -> Result<Arc<Vec<u8>>, String> {
        let name = format!("{stage}-{hash}");
        match &self.containers {
            Containers::Dir(d) => {
                let p = d.join(format!("{name}.bin"));
                std::fs::read(&p).map(Arc::new).map_err(|e| format!("{}: {e}", p.display()))
            }
            Containers::Store(source) => {
                if let Some(Some(c)) = lk(&self.mem.containers).get(&name).cloned() {
                    return Ok(c);
                }
                let source = source.as_ref().ok_or_else(|| format!("container {name} not in memory and the run has no store"))?;
                shaderdb::with(source, Kind::Source, |d| d.container(stage, hash))?.map(Arc::new).ok_or_else(|| format!("container {name} not in {}", source.display()))
            }
        }
    }

    /// Whether the shader's container can be had yet (live: the title's are hashed on a thread of
    /// their own, `live::container_queue`). Live this asks memory only.
    pub fn container_written(&self, stage: &str, hash: &str) -> bool {
        match &self.containers {
            Containers::Dir(d) => d.join(format!("{stage}-{hash}.bin")).exists(),
            Containers::Store(_) => lk(&self.mem.containers).contains_key(&format!("{stage}-{hash}")),
        }
    }

    fn keep(&self, key: String, t: Translated) -> Arc<Translated> {
        let t = Arc::new(t);
        lk(&self.mem.shaders).insert(key, t.clone());
        t
    }

    /// The interface of a translated shader (`spirv` empty), if memory has it: no file or database
    /// is read (the renderer's lookup). `None`: `obtain` on a translation thread brings it.
    pub fn ready(&self, stage: &str, hash: &str) -> Option<Arc<Translated>> {
        let key = stem(stage, hash);
        if let Some(t) = lk(&self.mem.shaders).get(&key) {
            return Some(t.clone());
        }
        let meta = lk(&self.mem.raw).remove(&key)?;
        // A row read at the start. One that does not parse, or a vertex shader's without its
        // signature, is left to `obtain`, which reads it again, counts it and makes it anew.
        let t = parse(stage, &meta).ok().filter(|t| !has_inputs(stage) || t.inputs.is_some())?;
        Some(self.keep(key, t))
    }

    /// Reads every translation's interface row and every rectangle geometry stage into memory, so
    /// `ready` and `rect_ready` answer for all of them without a job each (live, once at the
    /// start, on a translation thread): how many interfaces.
    pub fn preload(&self) -> Result<usize, String> {
        let mut rows = vec![];
        let tool = self.rect_tool();
        let stages = shaderdb::with(&self.db, Kind::Translations, |d| {
            d.interfaces(|hash, base, row| {
                if looks_whole(row.spirv_len).is_ok() {
                    rows.push((if base == 0 { hash.to_owned() } else { format!("{hash}.b{base}") }, row.meta));
                }
            })?;
            d.rect_stages(tool)
        })?;
        // A stage that is not SPIR-V is left out: `rect_gs` finds it, counts it and makes it again.
        let stages: Vec<(String, Arc<Vec<u32>>)> = stages.into_iter().filter_map(|(vs, ps, b)| Some((format!("{vs}-{ps}"), Arc::new(spirv_words(&b).ok()?)))).collect();
        lk(&self.mem.rect).extend(stages);
        let n = rows.len();
        lk(&self.mem.raw).extend(rows);
        self.mem.preloaded.store(n as u64, Relaxed);
        Ok(n)
    }

    /// A database row as an interface. `Err`: it is not what `make` writes.
    fn from_row(&self, stage: &str, hash: &str, row: &shaderdb::Interface) -> Result<Translated, String> {
        looks_whole(row.spirv_len)?;
        let mut t = parse(stage, &row.meta)?;
        if has_inputs(stage) && t.inputs.is_none() {
            // A row without the signature (none is written so; the import adds it): from the container.
            t.inputs = Some(crate::fmt::input_signature(&self.container(stage, hash)?));
        }
        Ok(t)
    }

    /// Removes an unusable entry (counted), so it is made again.
    fn forget(&self, stage: &str, hash: &str, why: &str) {
        count_remade(hash, why);
        lk(&self.mem.shaders).remove(&stem(stage, hash));
        if let Err(e) = self.store(Write::ForgetShader { hash: hash.to_owned(), base: push_base_of(stage) }) {
            db_error(&e);
        }
    }

    /// The shader's interface: from memory, else from the database, else translated now (and
    /// written). Reads the database and runs the tools: on a translation thread (xlate.rs), or in
    /// a tool. An entry that is there and cannot be used is removed, counted (`CACHE_REMADE`) and
    /// made again once, here.
    pub fn obtain(&self, stage: &str, hash: &str) -> Result<Arc<Translated>, String> {
        if let Some(t) = self.ready(stage, hash) {
            return Ok(t);
        }
        let mut unusable = None;
        match shaderdb::with(&self.db, Kind::Translations, |d| d.interface(hash, push_base_of(stage))) {
            Ok(Some(row)) => match self.from_row(stage, hash, &row) {
                Ok(t) => {
                    self.mem.looked_up.fetch_add(1, Relaxed);
                    return Ok(self.keep(stem(stage, hash), t));
                }
                Err(why) => {
                    self.forget(stage, hash, &why);
                    unusable = Some(why);
                }
            },
            Ok(None) => {}
            // Deliberate: a database that cannot be read costs the translation, not the shader.
            Err(e) => db_error(&e),
        }
        let said = |e: String| match &unusable {
            Some(why) => format!("cache entry unusable ({why}); making it again failed: {e}"),
            None => e,
        };
        let made = self.make(stage, hash).map_err(&said)?;
        let t = parse(stage, &made.meta).map_err(&said)?;
        let spirv = Arc::new(made.spirv);
        let key = stem(stage, hash);
        if self.writer.is_some() {
            // Until the writer has committed the row, a maker reads the SPIR-V here.
            lk(&self.mem.code).insert(key.clone(), spirv.clone());
        }
        self.store(Write::Shader { hash: hash.to_owned(), base: push_base_of(stage), meta: made.meta, spirv, dxil: made.dxil }).map_err(&said)?;
        self.mem.made.fetch_add(1, Relaxed);
        Ok(self.keep(key, t))
    }

    /// A translated shader's SPIR-V: from memory while its row is not committed, else read from
    /// the database, on the caller's thread: a pipeline maker's (pipejob.rs), never the
    /// renderer's. SPIR-V that is not whole is an error; its row is removed and counted, so the
    /// shader is translated again at its next need.
    pub fn code(&self, stage: &str, hash: &str) -> Result<Vec<u32>, String> {
        let key = stem(stage, hash);
        let kept = lk(&self.mem.code).get(&key).cloned();
        if let Some(c) = kept {
            self.mem.code_mem.fetch_add(1, Relaxed);
            return spirv_words(&c);
        }
        match shaderdb::with(&self.db, Kind::Translations, |d| d.spirv(hash, push_base_of(stage)))? {
            Some(b) => match spirv_words(&b) {
                Ok(w) => {
                    self.mem.code_db.fetch_add(1, Relaxed);
                    Ok(w)
                }
                Err(why) => {
                    self.forget(stage, hash, &why);
                    Err(format!("{hash}: {why} (removed from the shader database)"))
                }
            },
            None => {
                lk(&self.mem.shaders).remove(&key);
                Err(format!("{hash}: not in the shader database {}", self.db.display()))
            }
        }
    }

    /// The shader with its SPIR-V (the replayer and tools; live only for the mesh debug patch).
    pub fn translate(&self, stage: &str, hash: &str) -> Result<Translated, String> {
        let mut t = (*self.obtain(stage, hash)?).clone();
        t.spirv = match self.code(stage, hash) {
            Ok(w) => w,
            // Its row was unusable and is gone: made again once.
            Err(why) => {
                t = (*self.obtain(stage, hash).map_err(|e| format!("cache entry unusable ({why}); making it again failed: {e}"))?).clone();
                self.code(stage, hash).map_err(|e| format!("cache entry unusable ({why}) and again after it was made anew: {e}"))?
            }
        };
        Ok(t)
    }

    /// Whether the database's entry of the shader can be used: there, the meta of the shape
    /// `parse` reads, the SPIR-V whole by its length. An entry that is there and
    /// cannot be used is removed and counted (`CACHE_REMADE`), so the caller makes it again. For
    /// the warm step (`prepare`).
    pub fn usable(&self, stage: &str, hash: &str) -> bool {
        match shaderdb::with(&self.db, Kind::Translations, |d| d.interface(hash, push_base_of(stage))) {
            Ok(Some(row)) => match self.from_row(stage, hash, &row) {
                Ok(_) => true,
                Err(why) => {
                    self.forget(stage, hash, &why);
                    false
                }
            },
            Ok(None) => false,
            Err(e) => {
                db_error(&e);
                false
            }
        }
    }

    /// Translates many shaders at once: translate-dir over a folder (parallel), then dxil-probe in
    /// threads; written by this process, some shaders a transaction, so another process's writes
    /// get their turn and a kill loses little. How many were made.
    pub fn prepare(&self, wanted: &[(String, String)]) -> usize {
        // Not there, or there and unusable (made again, counted: `usable`).
        let todo: Vec<&(String, String)> = wanted.iter().filter(|(st, h)| !self.usable(st, h)).collect();
        if todo.is_empty() {
            return 0;
        }
        let Ok(dir) = self.scratch_new("batch") else { return 0 };
        let (tin, tout) = (dir.join("in"), dir.join("out"));
        std::fs::create_dir_all(&tin).unwrap();
        let mut stage_of: FxMap<&str, &str> = FxMap::default();
        for (stage, hash) in &todo {
            if let Ok(c) = self.container(stage, hash) {
                if std::fs::write(tin.join(format!("{stage}-{hash}.bin")), &*c).is_ok() {
                    stage_of.insert(hash, stage);
                }
            }
        }
        let _ = output(Command::new(&self.translate_dir).arg(&tin).arg(&tout));
        // (dir, hash) of every translated shader
        let mut found = vec![];
        for d in std::fs::read_dir(&tout).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                if let Some(h) = f.file_name().to_string_lossy().strip_suffix(".dxil") {
                    found.push((d.path(), h.to_owned()));
                }
            }
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let ok = std::sync::atomic::AtomicUsize::new(0);
        let waiting: Mutex<Vec<Write>> = Mutex::new(vec![]);
        let write = |batch: Vec<Write>| match self.write_now(&batch) {
            Ok(()) => {
                ok.fetch_add(batch.len(), Relaxed);
            }
            Err(e) => db_error(&e),
        };
        std::thread::scope(|sc| {
            for _ in 0..8 {
                sc.spawn(|| loop {
                    let i = next.fetch_add(1, Relaxed);
                    let Some((d, hash)) = found.get(i) else { break };
                    let Some(stage) = stage_of.get(hash.as_str()) else { continue };
                    let Ok(raw) = std::fs::read(d.join(format!("{hash}.meta.json"))) else { continue };
                    let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&raw) else { continue };
                    let Ok(container) = std::fs::read(tin.join(format!("{stage}-{hash}.bin"))) else { continue };
                    // The base as translate-dir's folder names the stage (the batch always did).
                    let base = push_base_of(&d.file_name().unwrap().to_string_lossy());
                    let spv = dir.join(format!("{hash}.b{base}.spv"));
                    let made = self.probe_one((stage, hash, base), d, meta, &container, &spv);
                    let _ = std::fs::remove_file(&spv);
                    let Ok(made) = made else { continue };
                    let batch = {
                        let mut w = lk(&waiting);
                        w.push(Write::Shader { hash: hash.clone(), base, meta: made.meta, spirv: Arc::new(made.spirv), dxil: made.dxil });
                        if w.len() >= 16 { std::mem::take(&mut *w) } else { vec![] }
                    };
                    if !batch.is_empty() {
                        write(batch);
                    }
                });
            }
        });
        let rest = std::mem::take(&mut *lk(&waiting));
        if !rest.is_empty() {
            write(rest);
        }
        let _ = std::fs::remove_dir_all(&dir);
        ok.load(Relaxed)
    }

    /// Translates the shader: translate-dir, then dxil-probe, in a scratch folder of this call.
    fn make(&self, stage: &str, hash: &str) -> Result<Made, String> {
        let dir = self.scratch_new(hash)?;
        let r = self.make_in(stage, hash, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    /// translate-dir over the one container in `dir`: the folder its output has the shader in.
    fn translate_one(&self, stage: &str, hash: &str, dir: &Path, container: &[u8]) -> Result<PathBuf, String> {
        let (tmp_in, tmp_out) = (dir.join("in"), dir.join("out"));
        std::fs::create_dir_all(&tmp_in).map_err(|e| e.to_string())?;
        let name = format!("{stage}-{hash}.bin");
        std::fs::write(tmp_in.join(&name), container).map_err(|e| format!("{}: {e}", tmp_in.display()))?;
        let o = output(Command::new(&self.translate_dir).arg(&tmp_in).arg(&tmp_out)).map_err(|e| e.to_string())?;
        if !o.status.success() {
            return Err(format!("translate-dir: {}", String::from_utf8_lossy(&o.stderr)));
        }
        let mut found = None;
        for d in std::fs::read_dir(&tmp_out).map_err(|e| e.to_string())?.flatten() {
            if d.path().join(format!("{hash}.dxil")).exists() {
                found = Some(d.path());
            }
        }
        found.ok_or_else(|| format!("victory-shader failed on {name}: {}", std::fs::read_to_string(tmp_out.join("failures.tsv")).unwrap_or_default()))
    }

    fn make_in(&self, stage: &str, hash: &str, dir: &Path) -> Result<Made, String> {
        let container = self.container(stage, hash)?;
        let out = self.translate_one(stage, hash, dir, &container)?;
        let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join(format!("{hash}.meta.json"))).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        self.probe_one((stage, hash, push_base_of(stage)), &out, meta, &container, &dir.join("out.spv"))
    }

    /// dxil-probe over the shader translate-dir left in `dir`, writing `spv`: the entry as it is
    /// kept. The meta is translate-dir's with the probe's wave sizes and, for a vertex shader, its
    /// container's input signature.
    fn probe_one(&self, (stage, hash, base): (&str, &str, u32), dir: &Path, mut meta: serde_json::Value, container: &[u8], spv: &Path) -> Result<Made, String> {
        let (dwords, roots) = interface(&meta)?;
        let root_arg = roots.iter().map(|(c, s)| format!("{c}:{s}")).collect::<Vec<_>>().join(",");
        let dxil = dir.join(format!("{hash}.dxil"));
        let mut cmd = Command::new(&self.probe);
        cmd.arg(&dxil).arg(spv).arg("--push-base").arg(base.to_string()).arg("--user-dwords").arg(dwords.to_string());
        if !root_arg.is_empty() {
            cmd.arg("--root").arg(&root_arg);
        }
        let said = output(&mut cmd).map_err(|e| e.to_string()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        let out = match said {
            Ok(out) if out.contains("\"status\":\"ok\"") => out,
            other => return Err(format!("dxil-spirv: {}", other.unwrap_or_else(|e| e))),
        };
        if let Some(w) = Waves::from_probe(&out) {
            w.keep_in_meta(&mut meta);
        }
        if has_inputs(stage) {
            meta["vs_inputs"] = serde_json::json!(crate::fmt::input_signature(container));
        }
        let spirv = std::fs::read(spv).map_err(|e| format!("dxil-spirv: {}: {e}", spv.display()))?;
        spirv_words(&spirv).map_err(|e| format!("dxil-spirv: {e}"))?;
        // The DXIL too (the rectangle geometry stage reads it, `dxil`; else a second translate-dir
        // run per shader). Without it the shader still counts: `dxil` makes it again.
        Ok(Made { meta: serde_json::to_vec(&meta).unwrap(), spirv, dxil: std::fs::read(&dxil).ok() })
    }

    /// For the periodic line: where the run's shaders came from and what is not written yet.
    pub fn report(&self) -> String {
        let m = &self.mem;
        let (unwritten, containers) = (lk(&m.code).len(), lk(&m.containers).values().filter(|c| c.is_some()).count());
        let errors = match (DB_ERRORS.load(Relaxed), FIRST_DB_ERROR.get()) {
            (0, _) => String::new(),
            (n, first) => format!("; database reads failed {n} (first: {})", first.map_or("?", String::as_str)),
        };
        format!(
            "shader db {}: {} interfaces read at the start, {} looked up, {} shaders translated in this run; makers read SPIR-V {} from the database, {} from memory; not written yet {unwritten} shaders, {containers} containers{errors}; {}",
            self.db.file_name().unwrap_or_default().to_string_lossy(),
            m.preloaded.load(Relaxed),
            m.looked_up.load(Relaxed),
            m.made.load(Relaxed),
            m.code_db.load(Relaxed),
            m.code_mem.load(Relaxed),
            self.writer.as_ref().map_or_else(|| "written in place".into(), |w| w.report())
        )
    }
}

impl Tools {
    /// The DXIL victory-shader makes of console shader `hash` (stage `stage`): kept in the
    /// database when the shader was translated, else made again from its container.
    fn dxil(&self, stage: &str, hash: &str) -> Result<Vec<u8>, String> {
        match shaderdb::with(&self.db, Kind::Translations, |d| d.dxil(hash)) {
            Ok(Some(d)) => return Ok(d),
            Ok(None) => {}
            Err(e) => db_error(&e),
        }
        let dir = self.scratch_new(&format!("dxil-{hash}"))?;
        let r = self.container(stage, hash).and_then(|c| self.translate_one(stage, hash, &dir, &c)).and_then(|out| std::fs::read(out.join(format!("{hash}.dxil"))).map_err(|e| e.to_string()));
        let _ = std::fs::remove_dir_all(&dir);
        let dxil = r.map_err(|e| format!("translate-dir made no DXIL of {stage}-{hash}: {e}"))?;
        if let Err(e) = self.store(Write::Dxil { hash: hash.to_owned(), dxil: dxil.clone() }) {
            db_error(&e);
        }
        Ok(dxil)
    }

    /// The build of the `rect-gs` tool (BLAKE3 of the binary, as `tools_fingerprint` keys the
    /// shader cache): part of a rectangle geometry stage's key, so a changed `rect_list_gs` is not
    /// hidden by stages an older tool made.
    pub(super) fn rect_tool(&self) -> &'static str {
        static TOOL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        TOOL.get_or_init(|| std::fs::read(rect_gs_path(&self.translate_dir)).map_or_else(|_| "unknown".into(), |b| blake3::hash(&b).to_hex()[..16].to_owned()))
    }

    /// The rectangle-list geometry stage of vertex shader `vs` with pixel shader `ps`, if memory
    /// has it (the renderer's lookup: nothing is read). `None`: `rect_gs` brings it.
    pub fn rect_ready(&self, vs: &str, ps: Option<&str>) -> Option<Arc<Vec<u32>>> {
        lk(&self.mem.rect).get(&format!("{vs}-{}", ps.unwrap_or("none"))).cloned()
    }

    /// The geometry stage victory-gpu gives a pipeline made for rectangle lists (topology type 19,
    /// pipeline/host.rs `rect_gs`): victory-shader's `rect_list_gs` over the translated vertex and
    /// pixel shaders' DXIL (the `rect-gs` tool beside translate-dir), through dxil-spirv like any
    /// stage. It completes each rectangle from the three vertices the vertex shader made, for
    /// every kind of draw. From memory, else the database, else made (both shaders must be
    /// translated first): on a translation thread.
    pub fn rect_gs(&self, vs: (&str, &str), ps: Option<(&str, &str)>) -> Result<Arc<Vec<u32>>, String> {
        let psn = ps.map_or("none", |p| p.1);
        if let Some(c) = self.rect_ready(vs.1, ps.map(|p| p.1)) {
            return Ok(c);
        }
        let key = format!("{}-{psn}", vs.1);
        let keep = |words: Vec<u32>| {
            let c = Arc::new(words);
            lk(&self.mem.rect).insert(key.clone(), c.clone());
            c
        };
        let tool = self.rect_tool();
        match shaderdb::with(&self.db, Kind::Translations, |d| d.rect_gs(tool, vs.1, psn)) {
            Ok(Some(b)) => match spirv_words(&b) {
                Ok(w) => return Ok(keep(w)),
                Err(why) => {
                    count_remade(&key, &why);
                    if let Err(e) = self.store(Write::ForgetRectGs { tool: tool.to_owned(), vs: vs.1.to_owned(), ps: psn.to_owned() }) {
                        db_error(&e);
                    }
                }
            },
            Ok(None) => {}
            Err(e) => db_error(&e),
        }
        let dir = self.scratch_new(&format!("rectgs-{key}"))?;
        let r = self.rect_make(vs, ps, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = r?;
        let words = spirv_words(&bytes).map_err(|e| format!("dxil-spirv (rect gs): {e}"))?;
        // Kept in memory for the run either way; the row is for later runs.
        if let Err(e) = self.store(Write::RectGs { tool: tool.to_owned(), vs: vs.1.to_owned(), ps: psn.to_owned(), spirv: Arc::new(bytes) }) {
            db_error(&e);
        }
        Ok(keep(words))
    }

    fn rect_make(&self, vs: (&str, &str), ps: Option<(&str, &str)>, dir: &Path) -> Result<Vec<u8>, String> {
        let put = |name: &str, bytes: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, bytes).map(|_| p).map_err(|e| e.to_string())
        };
        let vs_dxil = put("vs.dxil", &self.dxil(vs.0, vs.1)?)?;
        let ps_dxil = match ps {
            Some((st, h)) => put("ps.dxil", &self.dxil(st, h)?)?.display().to_string(),
            None => "-".into(),
        };
        let gs_dxil = dir.join("gs.dxil");
        let tool = rect_gs_path(&self.translate_dir);
        let o = output(Command::new(&tool).arg(&vs_dxil).arg(&ps_dxil).arg(&gs_dxil)).map_err(|e| format!("{}: {e}", tool.display()))?;
        if !o.status.success() {
            return Err(format!("rect-gs: {}", String::from_utf8_lossy(&o.stderr).trim()));
        }
        let spv = dir.join("gs.spv");
        let o = output(Command::new(&self.probe).arg(&gs_dxil).arg(&spv).arg("--push-base").arg("0").arg("--user-dwords").arg("0")).map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&o.stdout);
        if !said.contains("\"status\":\"ok\"") {
            return Err(format!("dxil-spirv (rect gs): {said}"));
        }
        std::fs::read(&spv).map_err(|e| e.to_string())
    }
}

/// Runs a tool to its end and returns its exit status and what it printed.
#[cfg(unix)]
pub(crate) fn output(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    cmd.output()
}

/// Runs a tool to its end and returns its exit status and what it printed. The tool prints into
/// two files, read once it has ended: with pipes, the read waits for every holder of the pipe's
/// other end, and on Windows another process started meanwhile inherits that end and can keep it
/// open long after the tool is gone.
#[cfg(windows)]
pub(crate) fn output(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = |kind: &str| std::env::temp_dir().join(format!("vkback-tool-{}-{n}.{kind}", std::process::id()));
    let (out, err) = (name("out"), name("err"));
    let status = cmd.stdin(std::process::Stdio::null()).stdout(std::fs::File::create(&out)?).stderr(std::fs::File::create(&err)?).status();
    let read = |p: &Path| {
        let bytes = std::fs::read(p).unwrap_or_default();
        let _ = std::fs::remove_file(p);
        bytes
    };
    let (stdout, stderr) = (read(&out), read(&err));
    Ok(std::process::Output { status: status?, stdout, stderr })
}
