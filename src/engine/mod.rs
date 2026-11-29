//! 変換エンジン。OS に依存しない純粋な状態機械。
//!
//! 入力は HID usage 単位のキーの押下/解放 (デバイス付き) とポインタの移動。
//! 出力は仮想キーボード/マウスに送るキーの押下/解放と、シェル実行などの副作用。
//! 時刻は呼び出し側から渡し、タイマーが必要なときは [`Engine::deadline`] で知らせる。

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use serde::Serialize;

use crate::config::{Action, Alone, Cond, Config, Dir, HoldMode, MouseSettings, TapDance, TapHold};
use crate::keys::{self, Mods, Usage};

pub type DevId = u32;
type PKey = (DevId, Usage);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum In {
    Key {
        dev: DevId,
        usage: Usage,
        down: bool,
    },
    /// OS が生成したキーリピート (standalone モードのみ)
    Repeat {
        dev: DevId,
        usage: Usage,
    },
    Pointer {
        dev: DevId,
        dx: i32,
        dy: i32,
        v: i32,
        h: i32,
    },
    /// 占有していないデバイスでのクリック (単押し判定などを取り消す)
    Activity,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Key { usage: Usage, down: bool },
    Repeat { usage: Usage },
    Pointer { dx: i32, dy: i32, v: i32, h: i32 },
    Shell(String),
    Open(String),
    Notify(String),
    Reload,
    Exit(String),
}

#[derive(Debug, Clone, Default)]
pub struct Context {
    pub app: Option<String>,
    pub input_source: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DevCtx {
    pub names: Vec<usize>,
    pub map: HashMap<Usage, Usage>,
    pub mouse: MouseSettings,
}

/// 再起動・再読み込みをまたいで残す状態 (トグルしたレイヤー、変数、一時停止)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Persist {
    pub paused: bool,
    /// トグルしたレイヤーの名前 (古い順)
    pub toggled: Vec<String>,
    pub vars: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub paused: bool,
    pub layers: Vec<String>,
    pub vars: Vec<(String, String)>,
    pub caps_word: bool,
    pub leader: bool,
    /// 押下中のキーの数 (キー自体は IPC で流さない)
    pub pressed: usize,
    pub app: Option<String>,
    pub input_source: Option<String>,
}

#[derive(Debug, Clone)]
enum Op {
    Dec(Usage),
    Unsuppress(Usage, i32),
    PopLayer(u64),
    StopMouse(Dir),
    StopScroll(Dir),
    StickyRelease(u64),
    StickyDone(u64),
    ReleaseGroup(u64),
}

#[derive(Debug, Default)]
struct Active {
    ops: Vec<Op>,
    primary: Option<Usage>,
}

#[derive(Debug)]
struct AloneState {
    key: PKey,
    t0: u64,
    alone: Action,
    timeout: u64,
    interrupted: bool,
    lazy_hold: Option<Action>,
}

#[derive(Debug)]
struct Sticky {
    id: u64,
    mods: Vec<Usage>,
    held: bool,
    used: bool,
    consumed: bool,
}

#[derive(Debug)]
enum Pending {
    TapHold {
        key: PKey,
        th: TapHold,
        t0: u64,
        suppress: Mods,
    },
    Combo {
        first: PKey,
        t0: u64,
        term: u64,
        candidates: Vec<usize>,
    },
    TapDance {
        key: PKey,
        td: TapDance,
        count: usize,
        held: bool,
        last: u64,
    },
}

const MOUSE_TICK_MS: u64 = 16;

pub struct Engine {
    cfg: Arc<Config>,
    pub apply_device_map: bool,
    ctx: Context,
    devs: HashMap<DevId, DevCtx>,
    now: u64,
    next_id: u64,
    outs: Vec<Out>,

    // 出力状態 (参照カウント方式。同じキーを複数の経路が押していても正しく離す)
    count: HashMap<Usage, i32>,
    suppressed: HashMap<Usage, i32>,
    emitted: BTreeSet<Usage>,

    // レイヤーと変数
    momentary: Vec<(usize, u64)>,
    toggled: Vec<usize>,
    oneshot_layer: Option<usize>,
    vars: HashMap<String, String>,

    // 押下中の物理キー → 離したときの処理
    active: HashMap<PKey, Active>,
    groups: HashMap<u64, Vec<Op>>,

    pending: Option<Pending>,
    buffer: VecDeque<In>,
    last_tap: Option<(PKey, u64)>,

    alone: Vec<AloneState>,
    sticky: Vec<Sticky>,
    caps_word: Option<u64>,
    leader: Option<(Vec<Usage>, u64)>,

    motion: HashMap<Dir, u64>,
    next_motion: Option<u64>,
    scroll: HashMap<Dir, u64>,
    pointer_rem: HashMap<DevId, (f64, f64)>,

    /// 物理的に押されているキー (デバイスごと。非常口の判定用)
    raw_down: BTreeSet<(DevId, Usage)>,
    paused: bool,
    paused_down: BTreeSet<(DevId, Usage)>,
}

impl Engine {
    pub fn new(cfg: Arc<Config>) -> Self {
        Engine {
            cfg,
            apply_device_map: true,
            ctx: Context::default(),
            devs: HashMap::new(),
            now: 0,
            next_id: 1,
            outs: Vec::new(),
            count: HashMap::new(),
            suppressed: HashMap::new(),
            emitted: BTreeSet::new(),
            momentary: Vec::new(),
            toggled: Vec::new(),
            oneshot_layer: None,
            vars: HashMap::new(),
            active: HashMap::new(),
            groups: HashMap::new(),
            pending: None,
            buffer: VecDeque::new(),
            last_tap: None,
            alone: Vec::new(),
            sticky: Vec::new(),
            caps_word: None,
            leader: None,
            motion: HashMap::new(),
            next_motion: None,
            scroll: HashMap::new(),
            pointer_rem: HashMap::new(),
            raw_down: BTreeSet::new(),
            paused: false,
            paused_down: BTreeSet::new(),
        }
    }

    pub fn config(&self) -> &Arc<Config> {
        &self.cfg
    }

    /// 設定を差し替える。押下中のものはすべて離す。
    pub fn set_config(&mut self, cfg: Arc<Config>) -> Vec<Out> {
        self.release_all();
        // トグル中のレイヤーは名前で引き継ぐ (設定の変更で番号が変わっても、消えたものだけ外れる)
        let names = self.toggled_names();
        self.cfg = cfg;
        self.toggled = self.layer_indices(&names);
        std::mem::take(&mut self.outs)
    }

    fn toggled_names(&self) -> Vec<String> {
        self.toggled
            .iter()
            .filter_map(|i| self.cfg.layers.get(*i).map(|l| l.name.clone()))
            .collect()
    }

    fn layer_indices(&self, names: &[String]) -> Vec<usize> {
        names
            .iter()
            .filter_map(|n| self.cfg.layers.iter().position(|l| &l.name == n))
            .filter(|i| *i != 0)
            .collect()
    }

    pub fn persist(&self) -> Persist {
        Persist {
            paused: self.paused,
            toggled: self.toggled_names(),
            vars: self.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }

    pub fn restore(&mut self, p: &Persist) -> Vec<Out> {
        self.toggled = self.layer_indices(&p.toggled);
        self.vars = p.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        self.set_paused(p.paused)
    }

    pub fn set_context(&mut self, ctx: Context) {
        self.ctx = ctx;
    }

    pub fn set_device(&mut self, dev: DevId, ctx: DevCtx) {
        self.devs.insert(dev, ctx);
    }

    pub fn remove_device(&mut self, dev: DevId) -> Vec<Out> {
        // そのデバイスの解放はもう届かないので、判定待ちと保留中のイベントを捨てる
        let ev_dev = |e: &In| match *e {
            In::Key { dev, .. } | In::Repeat { dev, .. } | In::Pointer { dev, .. } => Some(dev),
            In::Activity => None,
        };
        self.buffer.retain(|e| ev_dev(e) != Some(dev));
        let pending_dev = match &self.pending {
            Some(Pending::TapHold { key, .. }) | Some(Pending::TapDance { key, .. }) => Some(key.0),
            Some(Pending::Combo { first, .. }) => Some(first.0),
            None => None,
        };
        if pending_dev == Some(dev) {
            self.pending = None;
            self.replay();
        }
        self.raw_down.retain(|(d, _)| *d != dev);
        let held: Vec<(DevId, Usage)> = self.paused_down.iter().filter(|(d, _)| *d == dev).copied().collect();
        for k in held {
            self.paused_down.remove(&k);
            self.outs.push(Out::Key {
                usage: k.1,
                down: false,
            });
        }
        // そのデバイスで押下中のキーを離す
        let keys: Vec<PKey> = self.active.keys().filter(|k| k.0 == dev).copied().collect();
        for k in keys {
            self.key_up(k);
        }
        self.devs.remove(&dev);
        self.pointer_rem.remove(&dev);
        std::mem::take(&mut self.outs)
    }

    /// 出力中のキー
    pub fn pressed(&self) -> impl Iterator<Item = Usage> + '_ {
        self.emitted.iter().copied()
    }

    pub fn set_paused(&mut self, paused: bool) -> Vec<Out> {
        if paused && !self.paused {
            self.release_all();
        }
        self.paused = paused;
        std::mem::take(&mut self.outs)
    }

    /// すべて離して初期状態に戻す (終了時など)
    pub fn reset(&mut self) -> Vec<Out> {
        self.release_all();
        // デバイスを手放した後は解放イベントが届かないので、物理キーの記録も捨てる
        self.raw_down.clear();
        std::mem::take(&mut self.outs)
    }

    pub fn status(&self) -> Status {
        let mut seen = std::collections::HashSet::new();
        let layers: Vec<String> = self
            .active_layers()
            .into_iter()
            .filter(|i| seen.insert(*i))
            .map(|i| self.cfg.layers[i].name.clone())
            .collect();
        let mut vars: Vec<(String, String)> = self.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        vars.sort();
        Status {
            paused: self.paused,
            layers,
            vars,
            caps_word: self.caps_word.is_some(),
            leader: self.leader.is_some(),
            pressed: self.emitted.len(),
            app: self.ctx.app.clone(),
            input_source: self.ctx.input_source.clone(),
        }
    }

    /// 次に [`Engine::tick`] を呼ぶべき時刻
    pub fn deadline(&self) -> Option<u64> {
        let mut d: Vec<u64> = Vec::new();
        if let Some(t) = self.pending_deadline() {
            d.push(t);
        }
        if let Some(t) = self.next_motion {
            d.push(t);
        }
        d.extend(self.scroll.values().copied());
        if let Some(t) = self.caps_word {
            d.push(t.saturating_add(self.cfg.settings.caps_word_timeout_ms));
        }
        if let Some((_, t)) = &self.leader {
            d.push(*t);
        }
        d.into_iter().min()
    }

    fn map_usage(&self, dev: DevId, usage: Usage) -> Usage {
        if self.apply_device_map {
            self.devs
                .get(&dev)
                .and_then(|d| d.map.get(&usage))
                .copied()
                .unwrap_or(usage)
        } else {
            usage
        }
    }

    pub fn handle(&mut self, ev: In, now: u64) -> Vec<Out> {
        self.now = now;
        let ev = match ev {
            In::Key { dev, usage, down } => {
                if down {
                    self.raw_down.insert((dev, usage));
                    let ex = &self.cfg.settings.emergency_exit;
                    if !ex.is_empty() && ex.iter().all(|u| self.raw_down.iter().any(|(_, x)| x == u)) {
                        self.release_all();
                        self.outs.push(Out::Exit("emergency_exit が押されました".into()));
                        return std::mem::take(&mut self.outs);
                    }
                } else {
                    self.raw_down.remove(&(dev, usage));
                }
                In::Key {
                    dev,
                    usage: self.map_usage(dev, usage),
                    down,
                }
            }
            In::Repeat { dev, usage } => In::Repeat {
                dev,
                usage: self.map_usage(dev, usage),
            },
            other => other,
        };
        if self.paused {
            self.passthrough(ev);
        } else {
            self.feed(ev);
        }
        std::mem::take(&mut self.outs)
    }

    pub fn tick(&mut self, now: u64) -> Vec<Out> {
        self.now = now;
        if !self.paused {
            if self.pending_deadline().is_some_and(|d| now >= d) {
                self.check_pending(true);
            }
            if self
                .caps_word
                .is_some_and(|t| now >= t.saturating_add(self.cfg.settings.caps_word_timeout_ms))
            {
                self.caps_word = None;
            }
            if self.leader.as_ref().is_some_and(|(_, t)| now >= *t) {
                self.leader = None;
            }
            self.mouse_tick();
        }
        std::mem::take(&mut self.outs)
    }

    // ------------------------------------------------------------------------

    fn passthrough(&mut self, ev: In) {
        match ev {
            In::Key { dev, usage, down } => {
                if down {
                    self.paused_down.insert((dev, usage));
                } else {
                    self.paused_down.remove(&(dev, usage));
                }
                self.outs.push(Out::Key { usage, down });
            }
            In::Repeat { usage, .. } => self.outs.push(Out::Repeat { usage }),
            In::Pointer { dx, dy, v, h, .. } => self.outs.push(Out::Pointer { dx, dy, v, h }),
            In::Activity => {}
        }
    }

    fn feed(&mut self, ev: In) {
        // 一時停止中に押されて、再開後に離されたキー
        if let In::Key {
            dev,
            usage,
            down: false,
        } = ev
            && self.paused_down.remove(&(dev, usage))
        {
            self.outs.push(Out::Key { usage, down: false });
            return;
        }
        match ev {
            In::Pointer { dev, dx, dy, v, h } => return self.pointer(dev, dx, dy, v, h),
            In::Activity => {
                self.interrupt();
                if matches!(self.pending, Some(Pending::TapHold { .. })) {
                    self.resolve_tap_hold(false);
                }
                return;
            }
            _ => {}
        }
        if let Some(Pending::TapDance {
            key,
            count,
            held,
            last,
            td,
        }) = &mut self.pending
            && let In::Key { dev, usage, down } = ev
            && (dev, usage) == *key
        {
            *last = self.now;
            *held = down;
            if down {
                *count += 1;
            }
            if !down && *count >= td.actions.len() {
                self.resolve_tap_dance();
            }
            return;
        }
        if self.pending.is_some() {
            self.buffer.push_back(ev);
            self.check_pending(false);
        } else {
            self.process(ev, true);
        }
    }

    fn process(&mut self, ev: In, allow_combo: bool) {
        match ev {
            In::Key { dev, usage, down: true } => self.key_down((dev, usage), allow_combo),
            In::Key {
                dev,
                usage,
                down: false,
            } => self.key_up((dev, usage)),
            In::Repeat { dev, usage } => {
                if let Some(p) = self.active.get(&(dev, usage)).and_then(|a| a.primary) {
                    self.outs.push(Out::Repeat { usage: p });
                }
            }
            _ => {}
        }
    }

    fn replay(&mut self) {
        let buf = std::mem::take(&mut self.buffer);
        for ev in buf {
            self.feed(ev);
        }
    }

    // ---- 保留中の判定 ----------------------------------------------------------

    fn pending_deadline(&self) -> Option<u64> {
        match &self.pending {
            Some(Pending::TapHold { th, t0, .. }) => Some(t0.saturating_add(th.timeout_ms)),
            Some(Pending::Combo { t0, term, .. }) => Some(t0.saturating_add(*term)),
            Some(Pending::TapDance { td, last, .. }) => Some(last.saturating_add(td.term_ms)),
            None => None,
        }
    }

    fn check_pending(&mut self, timed_out: bool) {
        let timed_out = timed_out || self.pending_deadline().is_some_and(|d| self.now >= d);
        match &self.pending {
            None => {}
            Some(Pending::TapHold { key, th, .. }) => {
                let key = *key;
                let mode = th.mode;
                let mut released = false;
                let mut other_down = false;
                let mut permissive = false;
                let mut downs: Vec<PKey> = Vec::new();
                for e in &self.buffer {
                    if let In::Key { dev, usage, down } = *e {
                        if (dev, usage) == key {
                            if !down {
                                released = true;
                                break;
                            }
                            continue;
                        }
                        if down {
                            other_down = true;
                            downs.push((dev, usage));
                        } else if downs.contains(&(dev, usage)) {
                            permissive = true;
                        }
                    }
                }
                let hold = match mode {
                    HoldMode::Timeout => false,
                    HoldMode::HoldOnOtherKeyPress => other_down,
                    HoldMode::PermissiveHold => permissive,
                };
                if hold {
                    self.resolve_tap_hold(false);
                } else if released {
                    self.resolve_tap_hold(true);
                } else if timed_out {
                    self.resolve_tap_hold(false);
                }
            }
            Some(Pending::Combo { first, candidates, .. }) => {
                let first = *first;
                let cands = candidates.clone();
                let cfg = self.cfg.clone();
                let mut pressed = vec![first.1];
                let mut consumed = 0usize;
                let mut failed = false;
                for e in &self.buffer {
                    match e {
                        In::Key { usage, down: true, .. } => {
                            let possible = cands.iter().any(|c| {
                                let ks = &cfg.combos[*c].keys;
                                ks.contains(usage) && pressed.iter().all(|p| ks.contains(p))
                            });
                            if !possible || pressed.contains(usage) {
                                failed = true;
                                break;
                            }
                            pressed.push(*usage);
                            consumed += 1;
                        }
                        In::Key { down: false, .. } => {
                            failed = true;
                            break;
                        }
                        _ => {}
                    }
                }
                let covers = |c: &usize| pressed.iter().all(|p| cfg.combos[*c].keys.contains(p));
                let exact = cands
                    .iter()
                    .copied()
                    .find(|c| covers(c) && cfg.combos[*c].keys.len() == pressed.len());
                let superset_possible = cands
                    .iter()
                    .any(|c| covers(c) && cfg.combos[*c].keys.len() > pressed.len());
                match exact {
                    Some(c) if !superset_possible || timed_out || failed => self.fire_combo(c, first, consumed),
                    _ if failed || timed_out => {
                        self.pending = None;
                        self.process(
                            In::Key {
                                dev: first.0,
                                usage: first.1,
                                down: true,
                            },
                            false,
                        );
                        self.replay();
                    }
                    _ => {}
                }
            }
            Some(Pending::TapDance { .. }) => {
                let other = self.buffer.iter().any(|e| matches!(e, In::Key { down: true, .. }));
                if other || timed_out {
                    self.resolve_tap_dance();
                }
            }
        }
    }

    fn resolve_tap_hold(&mut self, tap: bool) {
        let Some(Pending::TapHold { key, th, suppress, .. }) = self.pending.take() else {
            return;
        };
        let action = if tap { &th.tap } else { &th.hold };
        self.bind(key, action, suppress);
        if tap {
            self.last_tap = Some((key, self.now));
        }
        self.replay();
    }

    fn resolve_tap_dance(&mut self) {
        let Some(Pending::TapDance {
            key, td, count, held, ..
        }) = self.pending.take()
        else {
            return;
        };
        let idx = count.clamp(1, td.actions.len()) - 1;
        let action = td.actions[idx].clone();
        if held {
            self.bind(key, &action, Mods::NONE);
        } else {
            self.tap(&action, Mods::NONE);
            self.after_press(key, &action);
        }
        self.replay();
    }

    fn fire_combo(&mut self, c: usize, first: PKey, consumed: usize) {
        self.pending = None;
        let cfg = self.cfg.clone();
        let mut members = vec![first];
        for _ in 0..consumed {
            if let Some(pos) = self.buffer.iter().position(|e| matches!(e, In::Key { down: true, .. }))
                && let Some(In::Key { dev, usage, .. }) = self.buffer.remove(pos)
            {
                members.push((dev, usage));
            }
        }
        self.interrupt();
        let action = cfg.combos[c].action.clone();
        let (ops, primary) = self.press(&action, Mods::NONE);
        let gid = self.id();
        self.groups.insert(gid, ops);
        for m in &members {
            self.active.insert(
                *m,
                Active {
                    ops: vec![Op::ReleaseGroup(gid)],
                    primary,
                },
            );
        }
        self.after_press(first, &action);
        self.replay();
    }

    // ---- キーの押下/解放 -----------------------------------------------------------

    /// 他のキーが押された: 単押し判定を取り消し、lazy な hold を確定し、ワンショットを「使用済み」にする
    fn interrupt(&mut self) {
        let lazy: Vec<(PKey, Action)> = self
            .alone
            .iter_mut()
            .filter_map(|a| {
                a.interrupted = true;
                a.lazy_hold.take().map(|h| (a.key, h))
            })
            .collect();
        for (key, hold) in lazy {
            let (ops, primary) = self.press(&hold, Mods::NONE);
            let e = self.active.entry(key).or_default();
            e.ops.extend(ops);
            e.primary = e.primary.or(primary);
        }
        for s in &mut self.sticky {
            if s.held {
                s.used = true;
            }
        }
    }

    fn key_down(&mut self, key: PKey, allow_combo: bool) {
        if self.active.contains_key(&key) {
            self.key_up(key);
        }
        self.interrupt();
        let cfg = self.cfg.clone();

        // リーダーキーの入力中
        if let Some((seq, _)) = &mut self.leader {
            seq.push(key.1);
            let seq = seq.clone();
            self.active.insert(key, Active::default());
            if let Some((_, a)) = cfg.leader.iter().find(|(s, _)| *s == seq) {
                self.leader = None;
                self.tap(a, Mods::NONE);
            } else if !cfg.leader.iter().any(|(s, _)| s.starts_with(&seq)) {
                self.leader = None;
            }
            return;
        }

        // 1. ルール (修飾キー条件つき)
        let held = self.held_mods().minus(key.1.mod_class());
        let rule = cfg.rules.iter().find(|r| {
            r.key == key.1
                && held.contains(r.mandatory)
                && r.optional.contains(held.minus(r.mandatory))
                && self.cond_ok(&r.when, key.0, true)
        });
        let (action, suppress) = match rule {
            Some(r) => (r.action.clone(), r.mandatory),
            None => {
                // 2. 同時押し
                if allow_combo {
                    let cands: Vec<usize> = cfg
                        .combos
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.keys.contains(&key.1) && self.cond_ok(&c.when, key.0, true))
                        .map(|(i, _)| i)
                        .collect();
                    if !cands.is_empty() {
                        let term = cands.iter().map(|c| cfg.combos[*c].term_ms).max().unwrap_or(0);
                        self.pending = Some(Pending::Combo {
                            first: key,
                            t0: self.now,
                            term,
                            candidates: cands,
                        });
                        return;
                    }
                }
                // 3. レイヤー
                (self.lookup(key), Mods::NONE)
            }
        };

        match &action {
            Action::TapHold(th) => {
                if let Some((k, t)) = self.last_tap
                    && k == key
                    && self.now.saturating_sub(t) <= th.quick_tap_ms
                {
                    self.bind(key, &th.tap, suppress);
                    return;
                }
                self.pending = Some(Pending::TapHold {
                    key,
                    th: (**th).clone(),
                    t0: self.now,
                    suppress,
                });
            }
            Action::TapDance(td) => {
                self.pending = Some(Pending::TapDance {
                    key,
                    td: (**td).clone(),
                    count: 1,
                    held: true,
                    last: self.now,
                });
            }
            Action::Alone(a) => self.press_alone(key, a),
            _ => self.bind(key, &action, suppress),
        }
    }

    fn press_alone(&mut self, key: PKey, a: &Alone) {
        let mut st = AloneState {
            key,
            t0: self.now,
            alone: a.alone.clone(),
            timeout: a.timeout_ms,
            interrupted: false,
            lazy_hold: None,
        };
        if a.lazy {
            st.lazy_hold = Some(a.hold.clone());
            self.active.insert(key, Active::default());
        } else {
            let (ops, primary) = self.press(&a.hold, Mods::NONE);
            self.active.insert(key, Active { ops, primary });
        }
        self.alone.push(st);
    }

    /// アクションを押下し、物理キーの解放時に戻す処理を登録する。
    fn bind(&mut self, key: PKey, action: &Action, suppress: Mods) {
        let (ops, primary) = self.press(action, suppress);
        self.active.insert(key, Active { ops, primary });
        self.after_press(key, action);
    }

    /// 1 回押されたあとの後処理 (ワンショットの消費)
    fn after_press(&mut self, key: PKey, action: &Action) {
        let passive = matches!(
            action,
            Action::Keys { key: None, .. }
                | Action::Sticky(_)
                | Action::None
                | Action::Transparent
                | Action::Layer(_)
                | Action::OneShotLayer(_)
                | Action::Toggle(_)
                | Action::CapsWord
                | Action::Leader
        );
        if passive {
            return;
        }
        self.oneshot_layer = None;
        let ids: Vec<u64> = self
            .sticky
            .iter_mut()
            .filter(|s| !s.held && !s.consumed)
            .map(|s| {
                s.consumed = true;
                s.id
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        match self.active.get_mut(&key) {
            Some(e) => {
                for id in ids {
                    e.ops.insert(0, Op::StickyDone(id));
                }
            }
            None => {
                for id in ids {
                    self.run_op(Op::StickyDone(id));
                }
            }
        }
    }

    fn key_up(&mut self, key: PKey) {
        let Some(a) = self.active.remove(&key) else { return };
        for op in a.ops.into_iter().rev() {
            self.run_op(op);
        }
        if let Some(pos) = self.alone.iter().position(|s| s.key == key) {
            let st = self.alone.remove(pos);
            if !st.interrupted && self.now.saturating_sub(st.t0) <= st.timeout {
                self.tap(&st.alone, Mods::NONE);
                self.after_press(key, &st.alone);
            }
        }
    }

    // ---- アクション ------------------------------------------------------------------

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn tap(&mut self, a: &Action, suppress: Mods) {
        let (ops, _) = self.press(a, suppress);
        for op in ops.into_iter().rev() {
            self.run_op(op);
        }
    }

    fn press(&mut self, a: &Action, suppress: Mods) -> (Vec<Op>, Option<Usage>) {
        let mut ops = Vec::new();
        match a {
            Action::None | Action::Transparent => {}
            Action::Keys { mods, key } => {
                if !suppress.is_empty() {
                    let targets: Vec<Usage> = self
                        .emitted
                        .iter()
                        .copied()
                        .filter(|u| !u.mod_class().is_empty() && suppress.contains(u.mod_class()))
                        .collect();
                    for u in targets {
                        let n = self.count.get(&u).copied().unwrap_or(0);
                        *self.suppressed.entry(u).or_default() += n;
                        ops.push(Op::Unsuppress(u, n));
                    }
                    self.sync();
                }
                let mut mods = mods.clone();
                if let Some(k) = key
                    && self.caps_word.is_some()
                {
                    let continues = k.is_digit()
                        || (k.page == keys::PAGE_KEYBOARD && matches!(k.id, 0x2A | 0x2D | 0x4C))
                        || k.is_modifier();
                    if k.is_letter() {
                        mods.push(keys::LEFT_SHIFT);
                        self.caps_word = Some(self.now);
                    } else if continues {
                        self.caps_word = Some(self.now);
                    } else {
                        self.caps_word = None;
                    }
                }
                for m in mods {
                    self.inc(m);
                    ops.push(Op::Dec(m));
                }
                self.sync();
                if let Some(k) = key {
                    self.inc(*k);
                    ops.push(Op::Dec(*k));
                    self.sync();
                    return (ops, Some(*k));
                }
                return (ops, None);
            }
            Action::Macro(v) => {
                for x in v {
                    self.tap(x, Mods::NONE);
                }
            }
            Action::Text(t) => {
                for c in t.chars() {
                    if let Some((u, shift)) = keys::ascii_key(c) {
                        let mods = if shift { vec![keys::LEFT_SHIFT] } else { vec![] };
                        self.tap(&Action::Keys { mods, key: Some(u) }, Mods::NONE);
                    }
                }
            }
            Action::Layer(i) => {
                let t = self.id();
                self.momentary.push((*i, t));
                ops.push(Op::PopLayer(t));
            }
            Action::Toggle(i) => {
                if let Some(p) = self.toggled.iter().position(|x| x == i) {
                    self.toggled.remove(p);
                } else {
                    self.toggled.push(*i);
                }
            }
            Action::OneShotLayer(i) => self.oneshot_layer = Some(*i),
            Action::To(i) => {
                self.toggled.clear();
                self.oneshot_layer = None;
                if *i != 0 {
                    self.toggled.push(*i);
                }
            }
            Action::Sticky(mods) => {
                // 待機中の同じワンショットをもう一度押したら解除
                if let Some(pos) = self
                    .sticky
                    .iter()
                    .position(|s| !s.held && !s.consumed && s.mods == *mods)
                {
                    let s = self.sticky.remove(pos);
                    for m in s.mods {
                        self.dec(m);
                    }
                    self.sync();
                } else {
                    let id = self.id();
                    for m in mods {
                        self.inc(*m);
                    }
                    self.sync();
                    self.sticky.push(Sticky {
                        id,
                        mods: mods.clone(),
                        held: true,
                        used: false,
                        consumed: false,
                    });
                    ops.push(Op::StickyRelease(id));
                }
            }
            Action::CapsWord => {
                self.caps_word = if self.caps_word.is_some() { None } else { Some(self.now) };
            }
            Action::Leader => {
                self.leader = Some((Vec::new(), self.now.saturating_add(self.cfg.settings.leader_timeout_ms)));
            }
            Action::Mouse(d) => {
                self.motion.insert(*d, self.now);
                if self.next_motion.is_none() {
                    self.next_motion = Some(self.now);
                    self.mouse_tick();
                }
                ops.push(Op::StopMouse(*d));
            }
            Action::Scroll(d) => {
                self.emit_scroll(*d);
                self.scroll.insert(
                    *d,
                    self.now
                        .saturating_add(self.cfg.settings.scroll_interval_ms.saturating_mul(4)),
                );
                ops.push(Op::StopScroll(*d));
            }
            Action::Shell(s) => self.outs.push(Out::Shell(s.clone())),
            Action::Open(s) => self.outs.push(Out::Open(s.clone())),
            Action::Notify(s) => self.outs.push(Out::Notify(s.clone())),
            Action::Reload => self.outs.push(Out::Reload),
            Action::SetVar(k, v) => {
                self.vars.insert(k.clone(), v.clone());
            }
            Action::ToggleVar(k) => {
                let on = self.vars.get(k).is_some_and(|v| v != "0" && !v.is_empty());
                self.vars.insert(k.clone(), if on { "0".into() } else { "1".into() });
            }
            // 入れ子 (マクロの中など) では単純化して扱う
            Action::TapHold(th) => return self.press(&th.tap.clone(), suppress),
            Action::Alone(al) => return self.press(&al.hold.clone(), suppress),
            Action::TapDance(td) => return self.press(&td.actions[0].clone(), suppress),
        }
        (ops, None)
    }

    fn run_op(&mut self, op: Op) {
        match op {
            Op::Dec(u) => {
                self.dec(u);
                self.sync();
            }
            Op::Unsuppress(u, n) => {
                let e = self.suppressed.entry(u).or_default();
                *e -= n;
                if *e <= 0 {
                    self.suppressed.remove(&u);
                }
                self.sync();
            }
            Op::PopLayer(t) => self.momentary.retain(|(_, x)| *x != t),
            Op::StopMouse(d) => {
                self.motion.remove(&d);
                if self.motion.is_empty() {
                    self.next_motion = None;
                }
            }
            Op::StopScroll(d) => {
                self.scroll.remove(&d);
            }
            Op::StickyRelease(id) => {
                if let Some(pos) = self.sticky.iter().position(|s| s.id == id) {
                    if self.sticky[pos].used {
                        let s = self.sticky.remove(pos);
                        for m in s.mods {
                            self.dec(m);
                        }
                        self.sync();
                    } else {
                        self.sticky[pos].held = false;
                    }
                }
            }
            Op::StickyDone(id) => {
                if let Some(pos) = self.sticky.iter().position(|s| s.id == id) {
                    let s = self.sticky.remove(pos);
                    for m in s.mods {
                        self.dec(m);
                    }
                    self.sync();
                }
            }
            Op::ReleaseGroup(g) => {
                if let Some(ops) = self.groups.remove(&g) {
                    for op in ops.into_iter().rev() {
                        self.run_op(op);
                    }
                }
            }
        }
    }

    // ---- 出力 --------------------------------------------------------------------

    fn inc(&mut self, u: Usage) {
        *self.count.entry(u).or_default() += 1;
    }

    fn dec(&mut self, u: Usage) {
        if let Some(c) = self.count.get_mut(&u) {
            *c -= 1;
            if *c <= 0 {
                self.count.remove(&u);
            }
        }
    }

    fn desired(&self) -> BTreeSet<Usage> {
        self.count
            .iter()
            .filter(|(u, c)| **c - self.suppressed.get(u).copied().unwrap_or(0) > 0)
            .map(|(u, _)| *u)
            .collect()
    }

    /// 出力したい状態と出力済みの状態の差分を出す。離す → 押す、修飾キーは先に押して後に離す。
    fn sync(&mut self) {
        let want = self.desired();
        let is_mod = |u: &Usage| !u.mod_class().is_empty();
        let ups: Vec<Usage> = self.emitted.difference(&want).copied().collect();
        let downs: Vec<Usage> = want.difference(&self.emitted).copied().collect();
        for u in ups
            .iter()
            .filter(|u| !is_mod(u))
            .chain(ups.iter().filter(|u| is_mod(u)))
        {
            self.outs.push(Out::Key { usage: *u, down: false });
        }
        for u in downs
            .iter()
            .filter(|u| is_mod(u))
            .chain(downs.iter().filter(|u| !is_mod(u)))
        {
            self.outs.push(Out::Key { usage: *u, down: true });
        }
        self.emitted = want;
    }

    fn held_mods(&self) -> Mods {
        self.emitted.iter().fold(Mods::NONE, |m, u| m.union(u.mod_class()))
    }

    fn release_all(&mut self) {
        self.pending = None;
        self.buffer.clear();
        self.active.clear();
        self.groups.clear();
        self.alone.clear();
        self.sticky.clear();
        self.momentary.clear();
        self.oneshot_layer = None;
        self.caps_word = None;
        self.leader = None;
        self.motion.clear();
        self.next_motion = None;
        self.scroll.clear();
        self.count.clear();
        self.suppressed.clear();
        self.sync();
        for (_, u) in std::mem::take(&mut self.paused_down) {
            self.outs.push(Out::Key { usage: u, down: false });
        }
    }

    // ---- レイヤーと条件 ---------------------------------------------------------------

    fn explicit_layers(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.momentary.iter().rev().map(|(i, _)| *i).collect();
        if let Some(i) = self.oneshot_layer {
            v.push(i);
        }
        v.extend(self.toggled.iter().rev());
        v
    }

    fn layer_order(&self, dev: DevId) -> Vec<usize> {
        let mut v = self.explicit_layers();
        for (i, l) in self.cfg.layers.iter().enumerate().rev() {
            if let Some(c) = &l.when
                && self.cond_ok(c, dev, false)
            {
                v.push(i);
            }
        }
        v.push(0);
        v
    }

    fn active_layers(&self) -> Vec<usize> {
        self.layer_order(DevId::MAX)
    }

    fn lookup(&self, key: PKey) -> Action {
        for i in self.layer_order(key.0) {
            let l = &self.cfg.layers[i];
            match l.bindings.get(&key.1) {
                Some(Action::Transparent) => continue,
                Some(a) => return a.clone(),
                None if l.opaque && i != 0 => return Action::None,
                None => continue,
            }
        }
        Action::key(key.1)
    }

    fn cond_ok(&self, c: &Cond, dev: DevId, check_layers: bool) -> bool {
        let app = self.ctx.app.as_deref().unwrap_or("");
        let src = self.ctx.input_source.as_deref().unwrap_or("");
        if !c.app.is_empty() && !c.app.iter().any(|r| r.is_match(app)) {
            return false;
        }
        if c.not_app.iter().any(|r| r.is_match(app)) {
            return false;
        }
        if !c.input_source.is_empty() && !c.input_source.iter().any(|r| r.is_match(src)) {
            return false;
        }
        if c.not_input_source.iter().any(|r| r.is_match(src)) {
            return false;
        }
        let names = self.devs.get(&dev).map(|d| d.names.as_slice()).unwrap_or(&[]);
        if !c.device.is_empty() && !c.device.iter().any(|d| names.contains(d)) {
            return false;
        }
        if c.not_device.iter().any(|d| names.contains(d)) {
            return false;
        }
        let var = |k: &str| self.vars.get(k).cloned().unwrap_or_else(|| "0".into());
        if !c.var.iter().all(|(k, v)| var(k) == *v) {
            return false;
        }
        if c.not_var.iter().any(|(k, v)| var(k) == *v) {
            return false;
        }
        if check_layers && (!c.layer.is_empty() || !c.not_layer.is_empty()) {
            let active = self.layer_order(dev);
            if !c.layer.is_empty() && !c.layer.iter().any(|l| active.contains(l)) {
                return false;
            }
            if c.not_layer.iter().any(|l| active.contains(l)) {
                return false;
            }
        }
        true
    }

    // ---- マウス ---------------------------------------------------------------------

    fn pointer(&mut self, dev: DevId, dx: i32, dy: i32, v: i32, h: i32) {
        let ms = self.devs.get(&dev).map(|d| d.mouse.clone()).unwrap_or(MouseSettings {
            speed: 1.0,
            scroll_speed: 1.0,
            ..Default::default()
        });
        let rem = self.pointer_rem.entry(dev).or_insert((0.0, 0.0));
        let fx = dx as f64 * ms.speed + rem.0;
        let fy = dy as f64 * ms.speed + rem.1;
        let (ox, oy) = (fx.trunc(), fy.trunc());
        *rem = (fx - ox, fy - oy);
        let sv = (v as f64 * ms.scroll_speed).round() as i32 * if ms.reverse_vertical { -1 } else { 1 };
        let sh = (h as f64 * ms.scroll_speed).round() as i32 * if ms.reverse_horizontal { -1 } else { 1 };
        if ox != 0.0 || oy != 0.0 || sv != 0 || sh != 0 {
            self.outs.push(Out::Pointer {
                dx: ox as i32,
                dy: oy as i32,
                v: sv,
                h: sh,
            });
        }
    }

    fn emit_scroll(&mut self, d: Dir) {
        let (v, h) = match d {
            Dir::Up => (1, 0),
            Dir::Down => (-1, 0),
            Dir::Left => (0, -1),
            Dir::Right => (0, 1),
        };
        self.outs.push(Out::Pointer { dx: 0, dy: 0, v, h });
    }

    fn mouse_tick(&mut self) {
        let s = &self.cfg.settings;
        if let Some(t) = self.next_motion
            && self.now >= t
            && !self.motion.is_empty()
        {
            let (mut dx, mut dy) = (0.0f64, 0.0f64);
            for (d, t0) in &self.motion {
                let ratio = if s.mouse_accel_ms == 0 {
                    1.0
                } else {
                    (self.now.saturating_sub(*t0) as f64 / s.mouse_accel_ms as f64).min(1.0)
                };
                let sp = s.mouse_speed + (s.mouse_max_speed - s.mouse_speed).max(0.0) * ratio;
                match d {
                    Dir::Up => dy -= sp,
                    Dir::Down => dy += sp,
                    Dir::Left => dx -= sp,
                    Dir::Right => dx += sp,
                }
            }
            self.outs.push(Out::Pointer {
                dx: dx.round() as i32,
                dy: dy.round() as i32,
                v: 0,
                h: 0,
            });
            self.next_motion = Some(self.now.saturating_add(MOUSE_TICK_MS));
        }
        let interval = s.scroll_interval_ms;
        let due: Vec<Dir> = self
            .scroll
            .iter()
            .filter(|(_, t)| self.now >= **t)
            .map(|(d, _)| *d)
            .collect();
        for d in due {
            self.emit_scroll(d);
            self.scroll.insert(d, self.now.saturating_add(interval));
        }
    }
}

#[cfg(test)]
mod tests;
