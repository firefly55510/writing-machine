//! 后台处理 worker：排版、预览渲染、G-code / PNG 导出都在 tokio 阻塞线程池执行。
//!
//! 界面层提交一个 [`ProcessJob`] 快照并拿到递增的 `generation`；之后每帧调用
//! [`PreviewWorker::poll`] 取回结果。新任务提交后，旧任务的 `generation` 不再是
//! 最新值，worker 会在阶段边界丢弃它（既不覆盖界面，也不再继续渲染）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::{self, UnboundedSender};

use wm_core::{
    AppSettings, Artwork, LayoutEngine, LayoutParams, MachineProfile, ProcessContext, Result,
    SourceInput,
};
use wm_font::FontLibrary;
use wm_gcode::{dialect_for, emit_program, plan, DialectConfig, PlanOptions, Toolpath};
use wm_layout::CopyTemplate;
use wm_render::Viewport;

/// 排版输入：常规布局（参数 + 输入）或誊写模板。
#[derive(Clone)]
pub enum ProcessKind {
    Layout(LayoutParams, SourceInput),
    Template(CopyTemplate),
}

/// 一次排版 / 导出任务的纯数据快照（`Send + 'static`），不借用 `AppService`。
#[derive(Clone)]
pub struct ProcessJob {
    pub kind: ProcessKind,
    pub fonts: Arc<FontLibrary>,
    pub font_name: Option<String>,
    pub settings: AppSettings,
    pub profile: MachineProfile,
}

impl ProcessJob {
    /// 执行排版（与 `AppService::process` 同一条 `LayoutService` 管线）。
    pub fn layout(&self) -> Result<Artwork> {
        match &self.kind {
            ProcessKind::Layout(params, input) => {
                let ctx = ProcessContext {
                    settings: &self.settings,
                    profile: &self.profile,
                };
                let mut service = wm_layout::LayoutService::from_arc(self.fonts.clone());
                service.font_name = self.font_name.clone();
                service.layout(input, params, &ctx)
            }
            ProcessKind::Template(tpl) => {
                let default_font = self.fonts.fonts.first();
                wm_layout::layout_template(tpl, &self.fonts, default_font)
            }
        }
    }

    /// 动作规划 + G-code 发射（与 `AppService::export_gcode` 同一管线）。
    pub fn plan_and_emit(&self, artwork: &Artwork) -> (Toolpath, String) {
        let options = PlanOptions {
            feed_rate: self.settings.feed_rate,
            jog_speed: self.settings.jog_speed,
            transform: self.profile.transform,
        };
        let toolpath = plan(artwork, &options);
        let config = DialectConfig::new(self.profile.clone()).with_script(
            self.settings.start_gcode.clone(),
            self.settings.end_gcode.clone(),
        );
        let mut dialect = dialect_for(config);
        let gcode = emit_program(&toolpath, dialect.as_mut());
        (toolpath, gcode)
    }
}

/// 按 `max_width × max_height` 自适应缩放整份结果首页为 PNG（留 12px 边距）。
pub fn render_export_png(
    artwork: &Artwork,
    max_width: u32,
    max_height: u32,
) -> std::result::Result<Vec<u8>, String> {
    let default_size = wm_core::Size::new(210.0, 297.0);
    let page_size = artwork
        .pages
        .first()
        .map(|p| p.size)
        .unwrap_or(default_size);
    let width = max_width.max(16);
    let height = max_height.max(16);
    let viewport = Viewport::fit(page_size, width, height, 12.0);
    wm_render::render_artwork_png(artwork, &viewport).map_err(|e| e.to_string())
}

/// 一次成功的 G-code 导出结果。
#[derive(Debug, Clone)]
pub struct GcodeExport {
    pub toolpath: Toolpath,
    pub gcode: String,
    pub out_path: PathBuf,
    pub write_result: std::result::Result<usize, String>,
}

/// 后台任务回传给界面层的结果。
pub enum WorkerOutcome {
    /// 排版完成。`generation` 等于最新值时界面才应采纳。
    Preview {
        generation: u64,
        result: std::result::Result<Artwork, String>,
    },
    /// 某一页的预览栅格（RGBA8，`width × height × 4`）。
    Page {
        generation: u64,
        page: usize,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    /// G-code 生成并尝试写入文件完成。
    ///
    /// `result` 为 `Err` 表示排版/规划失败（此时没有可用 Toolpath，不得下发）；
    /// `request` 用于丢弃被新导出取代的过期结果。
    Gcode {
        generation: u64,
        request: u64,
        result: std::result::Result<GcodeExport, String>,
    },
    /// PNG 导出完成。
    Png {
        generation: u64,
        request: u64,
        result: std::result::Result<(PathBuf, usize), String>,
    },
}

struct InFlightGuard(Arc<AtomicUsize>);

impl InFlightGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 后台排版/渲染 worker。
pub struct PreviewWorker {
    handle: tokio::runtime::Handle,
    /// 最新一次预览的编号；旧任务发现 `latest != 自己的 generation` 即放弃。
    latest: Arc<AtomicU64>,
    /// 最新一次 G-code / PNG 导出请求编号；旧导出发现编号过期即放弃。
    gcode_seq: Arc<AtomicU64>,
    png_seq: Arc<AtomicU64>,
    /// 串行化导出文件写入，避免过期任务覆盖新任务写入的内容。
    export_lock: Arc<Mutex<()>>,
    tx: UnboundedSender<WorkerOutcome>,
    rx: mpsc::UnboundedReceiver<WorkerOutcome>,
    in_flight: Arc<AtomicUsize>,
}

impl PreviewWorker {
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            handle,
            latest: Arc::new(AtomicU64::new(0)),
            gcode_seq: Arc::new(AtomicU64::new(0)),
            png_seq: Arc::new(AtomicU64::new(0)),
            export_lock: Arc::new(Mutex::new(())),
            tx,
            rx,
            in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// 最近一次提交的预览编号。
    pub fn current_generation(&self) -> u64 {
        self.latest.load(Ordering::SeqCst)
    }

    /// 是否仍有后台任务未结束（界面据此决定是否持续刷新）。
    pub fn has_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::SeqCst) > 0
    }

    fn bump(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 使在途预览及其分页渲染全部失效，返回新的编号。
    ///
    /// 当界面侧无法提交新预览（例如当前标签页缺少输入文件）时使用，
    /// 保证旧任务完成后的结果因编号不匹配而被丢弃。
    pub fn invalidate_preview(&self) -> u64 {
        self.bump()
    }

    /// 提交完整预览：排版 + 首页渲染（`width × height`，四周留 14px 边距）。
    ///
    /// 返回本次预览编号；界面应以该编号过滤 [`WorkerOutcome`]。
    pub fn submit_preview(&mut self, job: ProcessJob, width: u32, height: u32) -> u64 {
        let generation = self.bump();
        let latest = self.latest.clone();
        let tx = self.tx.clone();
        let guard = InFlightGuard::new(self.in_flight.clone());
        self.handle.spawn_blocking(move || {
            let _guard = guard;
            let result = job.layout();
            if latest.load(Ordering::SeqCst) != generation {
                return;
            }
            match result {
                Ok(artwork) => {
                    let first = artwork.pages.first().map(|page| {
                        let viewport = Viewport::fit(page.size, width, height, 14.0);
                        wm_render::render_page_rgba(page, &viewport)
                    });
                    let _ = tx.send(WorkerOutcome::Preview {
                        generation,
                        result: Ok(artwork),
                    });
                    if let Some(rgba) = first {
                        if latest.load(Ordering::SeqCst) == generation {
                            let _ = tx.send(WorkerOutcome::Page {
                                generation,
                                page: 0,
                                width,
                                height,
                                rgba,
                            });
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(WorkerOutcome::Preview {
                        generation,
                        result: Err(e.to_string()),
                    });
                }
            }
        });
        generation
    }

    /// 渲染指定页用于翻页预览；若期间提交了新的预览任务，结果会被丢弃。
    pub fn submit_page(
        &mut self,
        generation: u64,
        artwork: Arc<Artwork>,
        page: usize,
        width: u32,
        height: u32,
    ) {
        let latest = self.latest.clone();
        let tx = self.tx.clone();
        let guard = InFlightGuard::new(self.in_flight.clone());
        self.handle.spawn_blocking(move || {
            let _guard = guard;
            if latest.load(Ordering::SeqCst) != generation {
                return;
            }
            let Some(p) = artwork.pages.get(page) else {
                return;
            };
            let viewport = Viewport::fit(p.size, width, height, 14.0);
            let rgba = wm_render::render_page_rgba(p, &viewport);
            if latest.load(Ordering::SeqCst) == generation {
                let _ = tx.send(WorkerOutcome::Page {
                    generation,
                    page,
                    width,
                    height,
                    rgba,
                });
            }
        });
    }

    /// 后台执行「排版 → 规划 → G-code → 写文件」。不改变预览编号。
    ///
    /// 返回本次导出的请求编号；若期间又提交了新的导出，旧任务会被丢弃。
    pub fn submit_gcode(&mut self, job: ProcessJob, out_path: PathBuf) -> u64 {
        let generation = self.current_generation();
        let request = self.gcode_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let seq = self.gcode_seq.clone();
        let lock = self.export_lock.clone();
        let tx = self.tx.clone();
        let guard = InFlightGuard::new(self.in_flight.clone());
        self.handle.spawn_blocking(move || {
            let _guard = guard;
            let artwork = match job.layout() {
                Ok(a) => a,
                Err(e) => {
                    if seq.load(Ordering::SeqCst) == request {
                        let _ = tx.send(WorkerOutcome::Gcode {
                            generation,
                            request,
                            result: Err(format!("排版失败：{e}")),
                        });
                    }
                    return;
                }
            };
            if seq.load(Ordering::SeqCst) != request {
                return;
            }
            let (toolpath, gcode) = job.plan_and_emit(&artwork);
            let write_result = {
                let _write_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                // 拿到写锁后再次确认自己仍是最新请求，避免过期任务覆盖新导出的文件。
                if seq.load(Ordering::SeqCst) != request {
                    return;
                }
                std::fs::write(&out_path, gcode.as_bytes())
                    .map(|()| gcode.len())
                    .map_err(|e| format!("写入 {} 失败：{e}", out_path.display()))
            };
            if seq.load(Ordering::SeqCst) != request {
                return;
            }
            let _ = tx.send(WorkerOutcome::Gcode {
                generation,
                request,
                result: Ok(GcodeExport {
                    toolpath,
                    gcode,
                    out_path,
                    write_result,
                }),
            });
        });
        request
    }

    /// 后台把给定结果首页渲染为 PNG 并写文件。返回本次导出的请求编号。
    pub fn submit_png(
        &mut self,
        artwork: Arc<Artwork>,
        out_path: PathBuf,
        max_width: u32,
        max_height: u32,
    ) -> u64 {
        let generation = self.current_generation();
        let request = self.png_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let seq = self.png_seq.clone();
        let lock = self.export_lock.clone();
        let tx = self.tx.clone();
        let guard = InFlightGuard::new(self.in_flight.clone());
        self.handle.spawn_blocking(move || {
            let _guard = guard;
            if seq.load(Ordering::SeqCst) != request {
                return;
            }
            let png = match render_export_png(&artwork, max_width, max_height) {
                Ok(png) => png,
                Err(e) => {
                    if seq.load(Ordering::SeqCst) == request {
                        let _ = tx.send(WorkerOutcome::Png {
                            generation,
                            request,
                            result: Err(format!("渲染失败：{e}")),
                        });
                    }
                    return;
                }
            };
            let result = {
                let _write_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if seq.load(Ordering::SeqCst) != request {
                    return;
                }
                match std::fs::write(&out_path, &png) {
                    Ok(()) => Ok((out_path, png.len())),
                    Err(e) => Err(format!("写入 {} 失败：{e}", out_path.display())),
                }
            };
            if seq.load(Ordering::SeqCst) != request {
                return;
            }
            let _ = tx.send(WorkerOutcome::Png {
                generation,
                request,
                result,
            });
        });
        request
    }

    /// 取回已完成的结果（非阻塞，每帧调用）。
    pub fn poll(&mut self) -> Vec<WorkerOutcome> {
        let mut out = Vec::new();
        while let Ok(outcome) = self.rx.try_recv() {
            out.push(outcome);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use wm_core::{Align, PageTemplate, TextParams};
    use wm_font::{Gfont, Glyph};

    fn demo_font() -> Gfont {
        let square = |c: char| {
            Glyph::from_raw(
                c,
                &[0.0f32, -10.0, 10.0, -10.0, 10.0, 0.0, 0.0, 0.0, 0.0, -10.0],
                &[0, 1, 1, 1, 1],
            )
        };
        Gfont::from_glyphs("demo", "演示", 100, vec![square('中'), square('文')])
    }

    fn job(text: &str) -> ProcessJob {
        let params = TextParams {
            page: PageTemplate {
                width: 100.0,
                height: 100.0,
                left: 10.0,
                right: 10.0,
                top: 5.0,
                bottom: 5.0,
                rotation: 0.0,
            },
            font_size: 100.0,
            line_height: 1.0,
            letter_spacing: 0.0,
            align: Align::Left,
            first_line_indent: 0.0,
            hanging_indent: 0.0,
        };
        ProcessJob {
            kind: ProcessKind::Layout(
                LayoutParams::Text(params),
                SourceInput::Text(text.to_string()),
            ),
            fonts: Arc::new(FontLibrary::new(vec![demo_font()])),
            font_name: None,
            settings: AppSettings::default(),
            profile: MachineProfile::default(),
        }
    }

    fn wait_for(
        worker: &mut PreviewWorker,
        pending: &mut Vec<WorkerOutcome>,
        pred: impl Fn(&WorkerOutcome) -> bool,
    ) -> WorkerOutcome {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            pending.extend(worker.poll());
            if let Some(pos) = pending.iter().position(&pred) {
                return pending.remove(pos);
            }
            assert!(Instant::now() < deadline, "等待 worker 结果超时");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn submit_preview_returns_artwork_and_first_page() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut worker = PreviewWorker::new(rt.handle().clone());
        let gen = worker.submit_preview(job("中文"), 64, 64);
        assert_eq!(gen, 1);

        let mut pending = Vec::new();
        let preview = wait_for(
            &mut worker,
            &mut pending,
            |o| matches!(o, WorkerOutcome::Preview { generation, .. } if *generation == gen),
        );
        match preview {
            WorkerOutcome::Preview {
                result: Ok(art), ..
            } => assert_eq!(art.stroke_count(), 2),
            other => panic!(
                "unexpected: {}",
                matches!(other, WorkerOutcome::Preview { .. })
            ),
        }
        let page = wait_for(
            &mut worker,
            &mut pending,
            |o| matches!(o, WorkerOutcome::Page { generation, .. } if *generation == gen),
        );
        match page {
            WorkerOutcome::Page {
                page,
                width,
                height,
                rgba,
                ..
            } => {
                assert_eq!(page, 0);
                assert_eq!(rgba.len(), (width * height * 4) as usize);
            }
            _ => unreachable!(),
        }
        // 任务结束后 in_flight 归零
        let deadline = Instant::now() + Duration::from_secs(2);
        while worker.has_in_flight() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!worker.has_in_flight());
    }

    #[test]
    fn newer_preview_supersedes_older_generation() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut worker = PreviewWorker::new(rt.handle().clone());
        let old = worker.submit_preview(job("中文"), 64, 64);
        let new = worker.submit_preview(job("中"), 64, 64);
        assert!(new > old);

        // 最终一定能拿到最新编号的预览，且旧编号的预览不允许在新编号之后才被采纳。
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut latest_seen = 0u64;
        loop {
            for outcome in worker.poll() {
                if let WorkerOutcome::Preview { generation, result } = outcome {
                    if generation == new {
                        assert!(result.is_ok());
                        latest_seen = generation;
                    }
                }
            }
            if latest_seen == new {
                break;
            }
            assert!(Instant::now() < deadline, "等待最新预览超时");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn submit_gcode_writes_file_and_returns_toolpath() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut worker = PreviewWorker::new(rt.handle().clone());
        let dir = std::env::temp_dir().join("wm_app_worker_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.gcode");
        let request = worker.submit_gcode(job("中文"), path.clone());

        let mut pending = Vec::new();
        let outcome = wait_for(
            &mut worker,
            &mut pending,
            |o| matches!(o, WorkerOutcome::Gcode { request: r, .. } if *r == request),
        );
        match outcome {
            WorkerOutcome::Gcode {
                result: Ok(export), ..
            } => {
                assert!(!export.toolpath.actions.is_empty());
                assert!(export.gcode.contains("G21"));
                assert!(export.write_result.is_ok());
                assert_eq!(export.out_path, path);
                assert_eq!(std::fs::read_to_string(&path).unwrap(), export.gcode);
            }
            _ => unreachable!(),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn submit_gcode_layout_failure_reports_err() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut worker = PreviewWorker::new(rt.handle().clone());
        let mut bad = job("中文");
        bad.fonts = Arc::new(FontLibrary::new(Vec::new()));
        let dir = std::env::temp_dir().join("wm_app_worker_gcode_err_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.gcode");
        let request = worker.submit_gcode(bad, path.clone());

        let mut pending = Vec::new();
        let outcome = wait_for(
            &mut worker,
            &mut pending,
            |o| matches!(o, WorkerOutcome::Gcode { request: r, .. } if *r == request),
        );
        match outcome {
            WorkerOutcome::Gcode {
                result: Err(msg), ..
            } => assert!(msg.contains("排版失败"), "msg={msg}"),
            _ => unreachable!(),
        }
        assert!(!path.exists(), "排版失败不应写出 G-code 文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn submit_png_writes_png_file() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut worker = PreviewWorker::new(rt.handle().clone());
        let gen = worker.submit_preview(job("中文"), 64, 64);
        let mut pending = Vec::new();
        let preview = wait_for(
            &mut worker,
            &mut pending,
            |o| matches!(o, WorkerOutcome::Preview { generation, .. } if *generation == gen),
        );
        let WorkerOutcome::Preview {
            result: Ok(artwork),
            ..
        } = preview
        else {
            unreachable!()
        };

        let dir = std::env::temp_dir().join("wm_app_worker_png_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.png");
        let request = worker.submit_png(Arc::new(artwork), path.clone(), 200, 300);

        let outcome = wait_for(
            &mut worker,
            &mut pending,
            |o| matches!(o, WorkerOutcome::Png { request: r, .. } if *r == request),
        );
        match outcome {
            WorkerOutcome::Png {
                result: Ok((p, bytes)),
                ..
            } => {
                assert_eq!(p, path);
                let data = std::fs::read(&path).unwrap();
                assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
                assert_eq!(data.len(), bytes);
            }
            _ => unreachable!(),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
