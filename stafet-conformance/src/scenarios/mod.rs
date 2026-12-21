//! Every scenario, by the doc it checks. Adding one is a function and a line
//! in its file's `all()`.

mod access;
mod changes;
mod clocks;
mod events;
mod fencing;
mod hostile;
mod log;
mod names;
mod policies;
mod tasks;
mod versions;

use crate::Scenario;

pub(crate) fn all() -> Vec<Scenario> {
    let mut v = log::all();
    v.extend(events::all());
    v.extend(tasks::all());
    v.extend(changes::all());
    v.extend(fencing::all());
    v.extend(clocks::all());
    v.extend(access::all());
    v.extend(hostile::all());
    v.extend(names::all());
    v.extend(versions::all());
    v.extend(policies::all());
    v
}
