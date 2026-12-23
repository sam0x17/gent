//! Desktop owns gallery preferences. The daemon owns the boards and revisions.
use super::super::charts;
use crate::owner;
use anyhow::{Context, Result, ensure};
use arrangement::{Arrangement, Edit, GridSize};
use gent_protocol::OwnerOp;
use preferences::{Hidden, Label};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use uuid::Uuid;

mod arrangement;
mod grouping;
pub(super) mod popout;
pub(super) mod preferences;
mod remote;
#[cfg(test)]
mod tests;
pub(super) mod views;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revision {
    agent: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Click {
    agent: String,
    revision: u64,
    widget: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Collapse {
    agent: String,
    collapsed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Move {
    agent: String,
    // A missing destination is malformed. Only explicit null means the end.
    #[serde(deserialize_with = "Option::deserialize")]
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Dashboard(Layout),
    DashboardLayout(Layout),
    DashboardHide { agent: String },
    DashboardRestore { agent: String },
    DashboardCollapse(Collapse),
    DashboardGrid(GridSize),
    DashboardGridSpan { agent: String, span: u8 },
    DashboardMove(Move),
    DashboardClick(Click),
    DashboardRefresh(Revision),
}

#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub(super) enum TrayRequest {
    #[serde(rename = "tray_dashboard_open")]
    Open { request_id: String },
    #[serde(rename = "tray_dashboard")]
    Read(Layout),
    #[serde(rename = "tray_dashboard_hide")]
    Hide { agent: String },
    #[serde(rename = "tray_dashboard_collapse")]
    Collapse(Collapse),
    #[serde(rename = "tray_dashboard_grid")]
    Grid(GridSize),
    #[serde(rename = "tray_dashboard_grid_span")]
    GridSpan { agent: String, span: u8 },
    #[serde(rename = "tray_dashboard_move")]
    Move(Move),
    #[serde(rename = "tray_dashboard_refresh")]
    Refresh(Revision),
    #[serde(rename = "tray_dashboard_click")]
    Click(Click),
}

pub(super) enum Surface {
    Main,
    Tray { open_id: Option<String> },
}

impl TrayRequest {
    pub(super) fn into_dashboard(self) -> (Request, Surface) {
        let request = match self {
            Self::Open { request_id } => {
                return (
                    Request::Dashboard(Layout::default()),
                    Surface::Tray {
                        open_id: Some(request_id),
                    },
                );
            }
            Self::Read(layout) => Request::Dashboard(layout),
            Self::Hide { agent } => Request::DashboardHide { agent },
            Self::Collapse(value) => Request::DashboardCollapse(value),
            Self::Grid(size) => Request::DashboardGrid(size),
            Self::GridSpan { agent, span } => Request::DashboardGridSpan { agent, span },
            Self::Move(value) => Request::DashboardMove(value),
            Self::Refresh(board) => Request::DashboardRefresh(board),
            Self::Click(click) => Request::DashboardClick(click),
        };
        (request, Surface::Tray { open_id: None })
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Layout {
    palette: charts::Palette,
    // Index k-1 is the usable width of one chart when k cards share a row.
    chart_widths: Vec<u16>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            palette: charts::Palette::default(),
            chart_widths: vec![260],
        }
    }
}

impl Layout {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=4).contains(&self.chart_widths.len())
                && self.chart_widths.iter().all(|w| (160..=16384).contains(w)),
            "invalid dashboard chart widths"
        );
        Ok(())
    }
}

// During rolling upgrades the daemon may supply fields or widget kinds the desktop
// does not recognize. Preserve them for the native renderer.
#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Board {
    title: String,
    widgets: Vec<Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Row {
    agent: Uuid,
    chat: String,
    revision: u64,
    board: Board,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

struct View {
    file: PathBuf,
    layout: Layout,
    // Only the last complete set of daemon pages lives in memory.
    rows: Vec<Row>,
    hidden: Hidden,
    arrangement: Arrangement,
}

impl View {
    fn new(file: &Path, layout: Layout, mut rows: Vec<Row>) -> Result<Self> {
        layout.validate()?;
        let hidden = preferences::for_rows(file, &rows)?;
        let arrangement = Arrangement::for_rows(file, &rows)?;
        arrangement.apply(&mut rows);
        Ok(Self {
            file: file.into(),
            layout,
            rows,
            hidden,
            arrangement,
        })
    }

    fn visible(&self) -> impl Iterator<Item = &Row> {
        self.rows
            .iter()
            .filter(|row| !self.hidden.contains_key(&row.agent))
    }

    fn render(&self) -> Value {
        let mut rows: Vec<_> = self.visible().cloned().collect();
        for line in rows.chunks_mut(self.layout.chart_widths.len()) {
            let width = usize::from(self.layout.chart_widths[line.len() - 1]);
            for row in line {
                row.decorate(&self.layout, width);
            }
        }
        let mut frame = json!({"rows":rows,"hidden":self.labels()});
        self.arrangement.grid_size().add_to(&mut frame);
        frame
    }

    fn labels(&self) -> Vec<Value> {
        let mut labels: Vec<_> = self.hidden.iter().collect();
        labels.sort_by_cached_key(|(_, label)| label.chat.to_lowercase());
        labels
            .into_iter()
            .map(|(agent, label)| json!({"agent":agent, "chat":label.chat, "title":label.title}))
            .collect()
    }

    fn hide(&mut self, agent: Uuid) -> Result<Value> {
        let row = self
            .rows
            .iter()
            .find(|row| row.agent == agent)
            .context("Dashboard is no longer available. Refresh the dashboard.")?;
        let latest = Arrangement::load(&self.file)?;
        self.hidden = preferences::edit(&self.file, |hidden| {
            hidden.entry(agent).or_insert_with(|| Label::from(row));
        })?;
        self.set_arrangement(latest);
        Ok(self.render())
    }

    fn restore(&mut self, agent: Uuid) -> Result<Value> {
        ensure!(
            self.hidden.contains_key(&agent),
            "Dashboard is no longer hidden. Refresh the dashboard."
        );
        let latest = Arrangement::load(&self.file)?;
        self.hidden = preferences::edit(&self.file, |hidden| {
            hidden.remove(&agent);
        })?;
        // Reopening a hidden private file requires a fresh owner snapshot.
        if let Some(row) = self.rows.iter_mut().find(|row| row.agent == agent) {
            row.board.extra.remove("static_html");
            row.board.extra.remove("html");
        }
        self.set_arrangement(latest);
        Ok(self.render())
    }

    fn arrange(&mut self, edit: Edit) -> Result<Value> {
        let latest = Arrangement::edit(&self.file, &self.rows, &self.hidden, edit)?;
        self.set_arrangement(latest);
        Ok(self.render())
    }

    fn set_arrangement(&mut self, latest: Arrangement) -> bool {
        if latest == self.arrangement {
            return false;
        }
        self.arrangement = latest;
        self.arrangement.apply(&mut self.rows);
        true
    }
}

#[derive(Default)]
pub(super) struct Page {
    view: Option<View>,
    // A failed refresh preserves the display but invalidates its button actions.
    fresh: bool,
}

fn active_file(home: &Path) -> Option<PathBuf> {
    let cfg = crate::node_home::inspect(home).ok()?;
    gent_daemon::entitlements::paid(home, &cfg).then(|| preferences::path(home, &cfg))
}

fn example(layout: &Layout) -> Value {
    let mut sample: Value = serde_json::from_str(include_str!("../dashboard-example.json"))
        .expect("bundled dashboard example");
    sample["board"]["static_html"] = include_str!("../dashboard-example.html").into();
    // The example occupies a row of its own, even on a multi-column display.
    let width = layout.chart_widths.first().copied().unwrap_or(260);
    for widget in sample["board"]["widgets"]
        .as_array_mut()
        .expect("example widgets")
    {
        charts::decorate(widget, &layout.palette, width.into());
    }
    sample
}

impl Page {
    pub(super) async fn respond(
        &mut self,
        home: &Path,
        request: Request,
        surface: &Surface,
    ) -> Value {
        let main = matches!(surface, Surface::Main);
        let Some(file) = active_file(home) else {
            let layout = match &request {
                Request::Dashboard(layout) | Request::DashboardLayout(layout) => layout,
                _ => &Layout::default(),
            };
            return self.clear(true, main.then_some(layout));
        };
        let switched = self.view.as_ref().is_some_and(|v| v.file != file);
        if switched {
            *self = Self::default();
        }

        let result = match request {
            Request::Dashboard(layout) => {
                // On open, reuse private HTML only via a fresh digest confirmation.
                // Dropping the old comparison state forces a complete first frame.
                let rows = fetch(home, &file, self.view.as_ref(), None).await;
                if matches!(surface, Surface::Tray { open_id: Some(_) }) {
                    self.view = None;
                }
                if let Some(reply) = self.check_after_rpc(home, &file, main.then_some(&layout)) {
                    return reply;
                }
                match rows {
                    Ok(rows) => self
                        .refresh(&file, layout, rows)
                        .inspect_err(|_| self.fresh = false),
                    Err(error) => self.refresh_failed(&file, layout, error),
                }
            }
            Request::DashboardLayout(layout) => self.resize(layout),
            Request::DashboardHide { agent } => {
                self.view_mut().and_then(|v| v.hide(publisher(&agent)?))
            }
            Request::DashboardRestore { agent } => {
                self.view_mut().and_then(|v| v.restore(publisher(&agent)?))
            }
            Request::DashboardCollapse(Collapse { agent, collapsed }) => {
                self.view_mut().and_then(|v| {
                    v.arrange(Edit::Collapse {
                        agent: publisher(&agent)?,
                        collapsed,
                    })
                })
            }
            Request::DashboardMove(Move { agent, before }) => self.view_mut().and_then(|v| {
                v.arrange(Edit::Move {
                    agent: publisher(&agent)?,
                    before: before.as_deref().map(publisher).transpose()?,
                })
            }),
            Request::DashboardGrid(size) => {
                self.view_mut().and_then(|v| v.arrange(Edit::Grid(size)))
            }
            Request::DashboardGridSpan { agent, span } => self.view_mut().and_then(|v| {
                v.arrange(Edit::Span {
                    agent: publisher(&agent)?,
                    span,
                })
            }),
            Request::DashboardClick(Click {
                agent,
                revision,
                widget,
            }) => {
                let sent = self.action(home, &agent, revision, Some(widget)).await;
                if let Some(reply) =
                    self.check_after_rpc(home, &file, main.then_some(&Layout::default()))
                {
                    return reply;
                }
                sent
            }
            Request::DashboardRefresh(Revision { agent, revision }) => {
                let sent = self.action(home, &agent, revision, None).await;
                if let Some(reply) =
                    self.check_after_rpc(home, &file, main.then_some(&Layout::default()))
                {
                    return reply;
                }
                let mut reply = sent.unwrap_or_else(|e| json!({"error":e.to_string()}));
                reply["refresh_agent"] = agent.into();
                reply["refresh_revision"] = revision.into();
                Ok(reply)
            }
        };
        let mut reply = result.unwrap_or_else(|error| json!({"error":error.to_string()}));
        if !self.fresh
            && let Some(view) = &mut self.view
        {
            let mut removed = false;
            for row in &mut view.rows {
                removed |= row.board.extra.remove("static_html").is_some();
                removed |= row.board.extra.remove("html").is_some();
            }
            if removed {
                // An unavailable daemon cannot confirm continued access to the file.
                if let Value::Object(frame) = view.render() {
                    reply.as_object_mut().unwrap().extend(frame);
                }
            }
        }
        if switched && reply.get("rows").is_none() {
            reply.as_object_mut().unwrap().remove("unchanged");
            reply["rows"] = json!([]);
            if reply.get("hidden").is_none() {
                reply["hidden"] = json!([]);
            }
        }
        if main
            && self.fresh
            && reply["rows"].as_array().is_some_and(Vec::is_empty)
            && reply.get("error").is_none()
            && let Some(view) = &self.view
        {
            reply["example"] = example(&view.layout);
            reply["all_hidden"] = json!(!view.rows.is_empty());
        } else if !self.fresh && (reply.get("rows").is_some() || reply.get("error").is_some()) {
            reply["stale"] = true.into();
        }
        reply
    }

    fn clear(&mut self, locked: bool, example_layout: Option<&Layout>) -> Value {
        *self = Self::default();
        if locked {
            let mut reply = json!({"pro_required":true,"rows":[],"hidden":[]});
            if let Some(layout) = example_layout {
                reply["example"] = example(layout);
            }
            reply
        } else {
            json!({"rows":[],"hidden":[],"error":"Active cluster changed. Refresh the dashboard."})
        }
    }

    fn check_after_rpc(
        &mut self,
        home: &Path,
        file: &Path,
        example_layout: Option<&Layout>,
    ) -> Option<Value> {
        let current = active_file(home);
        (current.as_deref() != Some(file)).then(|| self.clear(current.is_none(), example_layout))
    }

    pub(super) fn add_grid_if_missing(&self, reply: &mut Value) {
        if reply.get("rows").is_some() && reply.get("grid_columns").is_none() {
            self.view
                .as_ref()
                .map(|v| v.arrangement.grid_size())
                .unwrap_or_default()
                .add_to(reply);
        }
    }

    fn view_mut(&mut self) -> Result<&mut View> {
        self.view.as_mut().context("Refresh the dashboard first.")
    }

    fn refresh(&mut self, file: &Path, layout: Layout, rows: Vec<Row>) -> Result<Value> {
        let next = View::new(file, layout, rows)?;
        let unchanged = self.fresh
            && self.view.as_ref().is_some_and(|v| {
                v.layout == next.layout
                    && v.arrangement.grid_size() == next.arrangement.grid_size()
                    && v.hidden == next.hidden
                    && v.rows.is_empty() == next.rows.is_empty()
                    && v.visible().eq(next.visible())
            });
        let reply = if unchanged {
            json!({"unchanged":true})
        } else {
            next.render()
        };
        self.view = Some(next);
        self.fresh = true;
        Ok(reply)
    }

    fn refresh_failed(
        &mut self,
        file: &Path,
        layout: Layout,
        error: anyhow::Error,
    ) -> Result<Value> {
        self.fresh = false;
        if let Some(view) = &mut self.view {
            // Local edits on the other surface also apply to a stale display.
            if view.set_arrangement(Arrangement::load(file)?) {
                let mut reply = view.render();
                reply["error"] = error.to_string().into();
                return Ok(reply);
            }
            return Err(error);
        }
        // On first open the daemon can be offline. The user can still restore
        // retained labels, and the next complete refresh supplies the live rows.
        let view = View::new(file, layout, Vec::new())?;
        let mut reply = json!({"hidden":view.labels(),"error":error.to_string()});
        view.arrangement.grid_size().add_to(&mut reply);
        self.view = Some(view);
        Ok(reply)
    }

    fn resize(&mut self, layout: Layout) -> Result<Value> {
        layout.validate()?;
        let Some(view) = self.view.as_mut() else {
            return Ok(json!({"unchanged":true,"layout_only":true}));
        };
        if !view.set_arrangement(Arrangement::load(&view.file)?) && view.layout == layout {
            return Ok(json!({"unchanged":true,"layout_only":true}));
        }
        view.layout = layout;
        let mut reply = view.render();
        reply["layout_only"] = true.into();
        Ok(reply)
    }

    async fn action(
        &mut self,
        home: &Path,
        agent: &str,
        revision: u64,
        widget: Option<String>,
    ) -> Result<Value> {
        let id = publisher(agent)?;
        let row = self
            .view
            .as_mut()
            .filter(|view| self.fresh && !view.hidden.contains_key(&id))
            .and_then(|view| view.rows.iter_mut().find(|row| row.agent == id))
            .context("Dashboard changed. Refresh before clicking.")?;
        row.action(home, revision, widget).await
    }
}

impl Row {
    fn decorate(&mut self, layout: &Layout, width: usize) {
        // Only the supervisor can supply presentation metadata. All
        // indices refer to this board's complete widget array.
        self.board.extra.remove("layout_v1");
        if let Some(groups) = grouping::sections(&self.board.widgets) {
            self.board.extra.insert("layout_v1".into(), groups);
        }
        for widget in &mut self.board.widgets {
            charts::decorate(widget, &layout.palette, width);
        }
    }

    async fn action(
        &mut self,
        home: &Path,
        revision: u64,
        widget: Option<String>,
    ) -> Result<Value> {
        ensure!(
            self.revision == revision,
            "Dashboard changed. Refresh before clicking."
        );
        let agent = self.agent.to_string();
        let request_id = Uuid::now_v7().to_string();
        if let Some(widget) = widget {
            owner(
                home,
                OwnerOp::DashboardClick {
                    agent,
                    revision,
                    widget,
                    request_id,
                },
            )
            .await?;
            return Ok(json!({"notice":"Action sent to chat."}));
        }
        let result = owner(
            home,
            OwnerOp::DashboardRefresh {
                agent,
                revision,
                request_id,
            },
        )
        .await?;
        let pending = result["refresh_pending"] == true;
        if pending {
            self.extra.insert("refresh_pending".into(), true.into());
        } else {
            self.extra.remove("refresh_pending");
        }
        Ok(json!({"refresh_pending":pending}))
    }
}

fn publisher(agent: &str) -> Result<Uuid> {
    Uuid::parse_str(agent).context("Invalid dashboard publisher")
}

#[derive(Deserialize)]
struct BoardPage {
    rows: Vec<Row>,
    next: Option<String>,
    #[serde(default)]
    remote_html_candidates: std::collections::BTreeMap<String, Vec<Uuid>>,
}

async fn fetch(
    home: &Path,
    file: &Path,
    previous: Option<&View>,
    selected: Option<&[Uuid]>,
) -> Result<Vec<Row>> {
    let mut after = None;
    let mut rows = Vec::new();
    loop {
        let mut page: BoardPage = serde_json::from_value(
            owner(
                home,
                OwnerOp::Dashboards {
                    after: after.clone(),
                },
            )
            .await?,
        )
        .context("invalid dashboard page")?;
        if let Some(selected) = selected {
            page.rows.retain(|row| selected.contains(&row.agent));
        }
        if !page.rows.is_empty() && !page.remote_html_candidates.is_empty() {
            let hidden = preferences::for_rows(file, &[])?;
            remote::project(home, &mut page, previous, &hidden).await;
        }
        rows.extend(page.rows);
        if selected.is_some_and(|ids| rows.len() >= ids.len()) {
            return Ok(rows);
        }
        let Some(cursor) = page.next else {
            return Ok(rows);
        };
        ensure!(
            after.as_ref().is_none_or(|a| a < &cursor),
            "invalid dashboard cursor"
        );
        after = Some(cursor);
    }
}
