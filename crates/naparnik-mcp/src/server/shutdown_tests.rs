use std::sync::mpsc::{Sender, channel};

use process_wrap::tokio::ChildWrapper;
use tokio::process::{Child, Command};

use super::ChildGuard;

#[derive(Debug)]
struct Probe {
    launcher: Child,
    stops: Sender<Option<u32>>,
}

impl ChildWrapper for Probe {
    fn inner(&self) -> &dyn ChildWrapper {
        &self.launcher
    }

    fn inner_mut(&mut self) -> &mut dyn ChildWrapper {
        &mut self.launcher
    }

    fn into_inner(self: Box<Self>) -> Box<dyn ChildWrapper> {
        Box::new(self.launcher)
    }

    fn start_kill(&mut self) -> std::io::Result<()> {
        self.stops
            .send(self.launcher.id())
            .map_err(std::io::Error::other)
    }
}

#[tokio::test]
async fn shutdown_stops_the_tree_once_before_collecting_the_launcher() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let (stops, recorded) = channel();
    let launcher = Command::new("true").spawn().unwrap();
    let id = launcher.id().unwrap();
    let child = Box::new(Probe { launcher, stops });
    let activity = naparnik_core::tool::activity::Activity::start().unwrap();
    ChildGuard::new(child, activity).stop().await;
    assert_eq!(recorded.try_iter().collect::<Vec<_>>(), [Some(id)]);
}
