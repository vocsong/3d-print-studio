//! How Studio reaches printers and the web. The tests have their own ways.

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use studio_core::{Secrets, SystemSecrets};
use studio_printer::{
    Clock, Connect,
    link::Trouble,
    p2s::{self, Certificate, P2s},
    records::Kind,
    simulator::Simulator,
};
use studio_providers::{PublicWeb, web::Web};

/// What Studio is called in the system's password store.
const NAME: &str = "Vocs 3D Studio";
/// How long the simulator takes for any print, in seconds. Long enough to pause it.
const SIMULATED: f64 = 90.0;

/// Looks which certificate the printer at an address has. That takes a moment.
pub type LookAt = Arc<dyn Fn(&str) -> Result<Certificate, Trouble> + Send + Sync>;

pub struct Reach {
    pub connect: Connect,
    pub web: Arc<dyn Web>,
    /// Where access codes and keys are kept.
    pub secrets: Arc<dyn Secrets>,
    pub look_at: LookAt,
    pub clock: Clock,
}

/// Seconds since 1970.
fn now() -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0.0, |now| now.as_secs_f64())
}

impl Reach {
    /// The real printers in the user's network, the simulator, and the real web.
    pub fn real() -> Self {
        let clock: Clock = Arc::new(now);
        let secrets: Arc<dyn Secrets> = Arc::new(SystemSecrets::new(NAME));
        let (time, codes) = (clock.clone(), secrets.clone());
        Self {
            connect: Box::new(move |_, printer| match &printer.kind {
                Kind::Simulator => {
                    let length = Some(SIMULATED);
                    Box::new(Simulator::new(&printer.serial, length, time.clone()))
                }
                Kind::P2s(address) => {
                    let (codes, name) = (codes.clone(), address.secret.clone());
                    // Read each time it's needed, so it isn't kept in memory.
                    let code = Box::new(move || codes.get(&name).ok().flatten());
                    let (host, pin) = (&address.host, &address.fingerprint);
                    Box::new(P2s::new(host, &printer.serial, pin, code, time.clone()))
                }
            }),
            web: Arc::new(PublicWeb::default()),
            secrets,
            look_at: Arc::new(p2s::look_at_certificate),
            clock,
        }
    }
}
