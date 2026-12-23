//! A detached viewer reads a visible dashboard or a saved grid.
use super::*;

#[derive(Deserialize)]
pub(in crate::desktop::pages) struct Request {
    agent: Uuid,
    request_id: Uuid,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
enum Action {
    #[serde(rename = "popout_dashboard")]
    Read {},
    #[serde(rename = "popout_grid")]
    Grid {},
    #[serde(rename = "popout_dashboard_refresh")]
    Refresh { revision: u64, target: Option<Uuid> },
    #[serde(rename = "popout_dashboard_click")]
    Click {
        revision: u64,
        widget: String,
        target: Option<Uuid>,
    },
}

fn visible(home: &Path, file: &Path, agent: Uuid) -> Result<()> {
    ensure!(
        active_file(home).as_deref() == Some(file)
            && !preferences::read(file)?.1.contains_key(&agent),
        "Dashboard unavailable."
    );
    Ok(())
}

impl Request {
    pub(in crate::desktop::pages) async fn respond(self, home: &Path) -> Value {
        let mut result = match active_file(home) {
            Some(file) => self.run(home, &file).await.unwrap_or_else(
                |error| json!({"rows":[],"error":error.to_string(),"read_failed":true}),
            ),
            None => json!({"rows":[],"pro_required":true}),
        };
        result["page"] = "popout_dashboard".into();
        result["agent"] = json!(self.agent);
        result["request_id"] = json!(self.request_id);
        result
    }

    async fn run(&self, home: &Path, file: &Path) -> Result<Value> {
        if matches!(self.action, Action::Grid {}) {
            let requested = self.grid(file)?;
            let mut rows = fetch(home, file, None, Some(&requested.agents)).await?;
            ensure!(
                active_file(home).as_deref() == Some(file),
                "Dashboard unavailable."
            );
            let grid = self.grid(file)?;
            let hidden = preferences::read(file)?.1;
            rows.retain(|row| !hidden.contains_key(&row.agent));
            grid.select(&mut rows);
            let layout = Layout::default();
            for row in &mut rows {
                row.decorate(&layout, usize::from(layout.chart_widths[0]));
            }
            let mut reply = json!({"rows":rows,"grid_name":grid.name});
            grid.size.add_to(&mut reply);
            return Ok(reply);
        }
        let target = match &self.action {
            Action::Refresh { target, .. } | Action::Click { target, .. } => *target,
            _ => None,
        };
        let agent = target.unwrap_or(self.agent);
        let check = || -> Result<()> {
            visible(home, file, agent)?;
            if target.is_some() {
                ensure!(
                    self.grid(file)?.agents.contains(&agent),
                    "Dashboard unavailable."
                );
            }
            Ok(())
        };
        check()?;
        let mut rows = fetch(home, file, None, Some(&[agent])).await?;
        check()?;
        let Some(mut row) = rows.pop() else {
            return Ok(json!({"rows":[]}));
        };
        let result = match &self.action {
            Action::Read {} | Action::Grid {} => {
                let layout = Layout::default();
                row.decorate(&layout, usize::from(layout.chart_widths[0]));
                json!({"rows":[row]})
            }
            Action::Refresh { revision, .. } => row.action(home, *revision, None).await?,
            Action::Click {
                revision, widget, ..
            } => row.action(home, *revision, Some(widget.clone())).await?,
        };
        check()?;
        Ok(result)
    }

    fn grid(&self, file: &Path) -> Result<views::Grid> {
        views::read(file)?
            .into_iter()
            .find(|grid| grid.id == self.agent)
            .context("Grid unavailable.")
    }
}
