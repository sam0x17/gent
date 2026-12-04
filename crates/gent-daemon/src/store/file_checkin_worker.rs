//! Wake only for a committed transfer update, a check-in deadline, or a delivery retry.
use super::*;
use std::{sync::Mutex, time::Duration};

enum Next {
    Deliver,
    Wait(Option<Duration>),
}

impl Store {
    fn next_file_checkin(&mut self) -> Result<Next> {
        let clock = requests::diagnostic_clock(&self.db, now())?;
        let mut timer = self.next_direct_file_checkin_at()?;
        if timer.is_some_and(|at| at <= clock) {
            self.direct_file_checkin_tick()?;
            timer = self.next_direct_file_checkin_at()?;
        }
        let delivery = self.next_direct_file_delivery_at()?;
        if delivery.is_some_and(|at| at <= clock) {
            return Ok(Next::Deliver);
        }
        let delay = timer
            .into_iter()
            .chain(delivery)
            .min()
            .map(|at| Duration::from_secs(at.saturating_sub(clock).clamp(0, 300) as u64));
        Ok(Next::Wait(delay))
    }
}

pub(crate) async fn poll(store: Arc<Mutex<Store>>) -> Result<Option<Duration>> {
    match crate::access::run(
        store.clone(),
        "next transfer check-in",
        Store::next_file_checkin,
    )
    .await?
    {
        Next::Wait(delay) => Ok(delay),
        Next::Deliver => {
            crate::sync::admission::local_data(store.clone(), vec![]).await?;
            crate::access::run(
                store,
                "transfer check-in delivery",
                Store::deliver_direct_file_checkins,
            )
            .await?;
            Ok(Some(Duration::ZERO))
        }
    }
}
