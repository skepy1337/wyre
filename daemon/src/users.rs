use std::collections::HashMap;
use std::fs;
use std::ops::{Range, RangeInclusive};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const NO_ISOLATION: &str = "/etc/wyre/no-user-isolation";
const HOST_ROOT: &str = "/run/host/root";

// system uids above UID_MIN, from https://systemd.io/UIDS-GIDS
const DYNAMIC_USERS: RangeInclusive<u32> = 61184..=65519;
const NOBODY: u32 = 65534;

pub struct Users {
    // the first uid that isn't a system account's
    uid_min: u32,
    // uids handed to a user for rootless containers
    subuids: Vec<(Range<u32>, u32)>,
    isolated: bool,
}

impl Users {
    pub fn load() -> Users {
        let uid_min = read_etc("login.defs")
            .lines()
            .find_map(|line| {
                let mut words = line.split_whitespace();
                (words.next() == Some("UID_MIN")).then(|| words.next()?.parse().ok())?
            })
            .unwrap_or(1000);
        let mut users = Users { uid_min, subuids: Vec::new(), isolated: true };
        users.refresh();
        users
    }

    pub fn refresh(&mut self) {
        let on_host = Path::new(HOST_ROOT).join(NO_ISOLATION.trim_start_matches('/'));
        let isolated = ![Path::new(NO_ISOLATION), &on_host].into_iter().any(made_by_root);
        if isolated != self.isolated {
            if isolated {
                println!("User isolation is on");
            } else {
                println!("User isolation is off, as {NO_ISOLATION} exists");
            }
        }
        self.isolated = isolated;
        self.subuids = parse_subuids(&read_etc("subuid"), &read_etc("passwd"));
    }

    pub fn can_see(&self, client: u32, pid: u32, owner: u32) -> bool {
        let owner = self.user_behind_container(owner);
        // a pid of 0 is an unknown owner, who could be anyone
        !self.isolated
            || client == 0
            || pid != 0 && (owner == client || self.is_system(owner))
    }

    fn user_behind_container(&self, uid: u32) -> u32 {
        let range = self.subuids.iter().find(|(range, _)| range.contains(&uid));
        range.map_or(uid, |&(_, user)| user)
    }

    /// anything else is a person
    fn is_system(&self, uid: u32) -> bool {
        uid < self.uid_min || DYNAMIC_USERS.contains(&uid) || uid == NOBODY
    }
}

/// a file in the host's /etc, which the flatpak's /etc may not have
fn read_etc(name: &str) -> String {
    let read = |root: &str| fs::read(Path::new(root).join("etc").join(name));
    let bytes = read(HOST_ROOT).or_else(|_| read("/")).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `user:first:count` lines
fn parse_subuids(subuid: &str, passwd: &str) -> Vec<(Range<u32>, u32)> {
    let uids: HashMap<&str, u32> = passwd
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            Some((fields.next()?, fields.nth(1)?.parse().ok()?))
        })
        .collect();
    subuid
        .lines()
        .filter_map(|line| {
            let mut fields = line.trim().split(':');
            let user = fields.next()?;
            let user = uids.get(user).copied().or_else(|| user.parse().ok())?;
            let first: u32 = fields.next()?.parse().ok()?;
            let count = fields.next()?.parse().ok()?;
            Some((first..first.saturating_add(count), user))
        })
        .collect()
}

fn made_by_root(path: &Path) -> bool {
    let Ok(file) = fs::symlink_metadata(path) else {
        return false;
    };
    file.is_file()
        && file.uid() == 0
        && path.ancestors().skip(1).all(|dir| {
            fs::metadata(dir).is_ok_and(|dir| dir.uid() == 0 && dir.mode() & 0o022 == 0)
        })
}
