use anyhow::{Context as _, Result};

use super::{HeadlessSession, bench::timing_stat, probe_doc};

pub(super) fn bench_page_find(session: &HeadlessSession) -> Result<()> {
    let doc = probe_doc(std::iter::repeat_n(
        "Notes remain attached to notes.",
        1_024,
    ))?;
    session.update(|view, _, cx| view.set_document(doc, cx))?;
    session.headless_win.request_frame();
    let times = session.update(|view, _, _| -> Result<_> {
        let layout = view.flow_layout().context("page layout")?;
        let snapshot = view.page_snapshot().context("page snapshot")?;
        let mut find = blocksuite_editor::page_find::PageFind::default();
        find.sync(snapshot, 0, &layout, "notes", false);
        let mut times = Vec::with_capacity(100);
        for revision in 1..=100 {
            let start = ui::clock_now();
            find.sync(snapshot, revision, &layout, "notes", false);
            times.push(start.elapsed().as_secs_f64() * 1_000.0);
            anyhow::ensure!(find.count().1 == 2_048, "find must index every match");
        }
        Ok(timing_stat(times))
    })??;
    println!(
        "page find 1024 blocks: median/p95 {:.3}/{:.3} ms",
        times.median, times.p95
    );
    Ok(())
}
