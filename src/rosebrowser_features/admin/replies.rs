use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use crate::events::ChatboxEvent;

use super::{
    command::{CharacterName, QueryKind, Rate},
    SUPPORT_ROSTER_SENDER,
};

const REPLY_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_PLAYER_ROWS: usize = 4096;

#[derive(Default)]
pub(super) struct PlayerCounts {
    pub(super) total: usize,
    pub(super) distinct_ips: usize,
    pub(super) shared_ip_sessions: usize,
    pub(super) unknown_ip_sessions: usize,
}

pub(super) struct Player {
    pub(super) level: u32,
    pub(super) job: u16,
}

#[derive(Default)]
pub(super) struct Players {
    pub(super) counts: PlayerCounts,
    pub(super) rows: BTreeMap<CharacterName, Player>,
}

type Rates = [i32; Rate::ALL.len()];

#[derive(Default)]
pub(super) struct Replies {
    pub(super) players: Option<Players>,
    pub(super) rates: Option<Rates>,
    pub(super) error: Option<&'static str>,
    pending: Option<Pending>,
}

struct Pending {
    kind: QueryKind,
    deadline: Instant,
    data: ReplyData,
}

enum ReplyData {
    Players {
        acknowledged: bool,
        data: Option<Players>,
    },
    Rates([Option<i32>; Rate::ALL.len()]),
}

enum Snapshot {
    Players(Players),
    Rates(Rates),
}

impl Replies {
    pub(super) fn waiting(&self) -> Option<QueryKind> {
        self.pending.as_ref().map(|pending| pending.kind)
    }

    pub(super) fn start(&mut self, kind: QueryKind, now: Instant) {
        self.error = None;
        let data = match kind {
            QueryKind::Players | QueryKind::SupportPlayers => {
                self.players = None;
                ReplyData::Players {
                    // /support_players starts directly with the count.
                    acknowledged: kind == QueryKind::SupportPlayers,
                    data: None,
                }
            }
            QueryKind::Rates => {
                self.rates = None;
                ReplyData::Rates([None; Rate::ALL.len()])
            }
        };
        self.pending = Some(Pending {
            kind,
            deadline: now + REPLY_TIMEOUT,
            data,
        });
    }

    pub(super) fn expire(&mut self, now: Instant) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| now >= pending.deadline)
        {
            self.pending = None;
            self.error = Some("No complete server reply. You can refresh again.");
        }
    }

    pub(super) fn receive(&mut self, event: &ChatboxEvent) {
        // Whisper packets have no request ID or separate system-sender bit. The fork
        // reserves SERVER and forbids spaces in character names. Require an active
        // refresh and its exact response sequence. Results are display data only.
        let ChatboxEvent::Whisper(from, text) = event else {
            return;
        };
        let Some(pending) = &mut self.pending else {
            return;
        };
        if from == "SERVER" && text.strip_prefix("Failed: ") == Some(pending.kind.line()) {
            self.pending = None;
            self.error = Some("The server rejected the refresh. See game chat for details.");
            return;
        }
        let sender = match pending.kind {
            QueryKind::SupportPlayers => SUPPORT_ROSTER_SENDER,
            QueryKind::Players | QueryKind::Rates => "SERVER",
        };
        if from != sender {
            return;
        }
        if let Some(snapshot) = pending.receive(text) {
            self.pending = None;
            match snapshot {
                Snapshot::Players(players) => self.players = Some(players),
                Snapshot::Rates(rates) => self.rates = Some(rates),
            }
        }
    }
}

impl Pending {
    fn receive(&mut self, text: &str) -> Option<Snapshot> {
        let success = text.strip_prefix("Success: ") == Some(self.kind.line());
        match &mut self.data {
            ReplyData::Players { acknowledged, data } => {
                // The command system acknowledges /players before the admin event
                // system emits its count followed by the rows.
                if success {
                    *acknowledged = true;
                } else if *acknowledged {
                    match data {
                        None => {
                            let counts = parse_counts(text, self.kind)?;
                            if counts.total == 0 {
                                return Some(Snapshot::Players(Players::default()));
                            }
                            *data = Some(Players {
                                counts,
                                ..Default::default()
                            });
                        }
                        Some(players) => {
                            let (name, player) = parse_player(text)?;
                            players.rows.entry(name).or_insert(player);
                            if players.rows.len() == players.counts.total {
                                return data.take().map(Snapshot::Players);
                            }
                        }
                    }
                }
            }
            ReplyData::Rates(values) => {
                // /rate list emits its entries before the success line.
                if success && values.iter().all(Option::is_some) {
                    return Some(Snapshot::Rates(values.map(Option::unwrap)));
                }
                if success {
                    // Don't carry missing/partial data into a later response.
                    values.fill(None);
                } else if let Some((rate, value)) = parse_rate(text) {
                    values[rate as usize].get_or_insert(value);
                }
            }
        }
        None
    }
}

fn unsigned<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_counts(text: &str, kind: QueryKind) -> Option<PlayerCounts> {
    if kind == QueryKind::SupportPlayers {
        let total = unsigned(text.strip_prefix("PLAYER_COUNT|")?)?;
        return (total <= MAX_PLAYER_ROWS).then_some(PlayerCounts {
            total,
            ..Default::default()
        });
    }
    if text == "PLAYER_LIST_EMPTY" {
        return Some(PlayerCounts::default());
    }
    let mut fields = text.strip_prefix("PLAYER_COUNT|")?.split('|');
    let counts = PlayerCounts {
        total: unsigned(fields.next()?)?,
        distinct_ips: unsigned(fields.next()?)?,
        shared_ip_sessions: unsigned(fields.next()?)?,
        unknown_ip_sessions: unsigned(fields.next()?)?,
    };
    if fields.next().is_some()
        || !(1..=MAX_PLAYER_ROWS).contains(&counts.total)
        || counts.unknown_ip_sessions > counts.total
    {
        return None;
    }
    let known = counts.total - counts.unknown_ip_sessions;
    (counts.distinct_ips <= known && counts.shared_ip_sessions <= known).then_some(counts)
}

fn parse_player(text: &str) -> Option<(CharacterName, Player)> {
    let mut fields = text.strip_prefix("PLAYER|")?.split('|');
    let name = CharacterName::parse(fields.next()?)?;
    let level = unsigned(fields.next()?)?;
    let job = unsigned(fields.next()?)?;
    fields
        .next()
        .is_none()
        .then_some((name, Player { level, job }))
}

fn parse_rate(text: &str) -> Option<(Rate, i32)> {
    let (key, value) = text.strip_prefix("RATE|")?.split_once('|')?;
    let rate = Rate::ALL.into_iter().find(|rate| rate.key() == key)?;
    let value = if value.starts_with('-') {
        value.parse().ok()?
    } else {
        unsigned(value)?
    };
    Some((rate, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whisper(replies: &mut Replies, text: &str) {
        replies.receive(&ChatboxEvent::Whisper("SERVER".into(), text.into()));
    }

    #[test]
    fn support_roster_requires_its_own_sender_and_count_without_ip_stats() {
        let mut replies = Replies::default();
        let support = |text: &str| ChatboxEvent::Whisper("Support Panel".into(), text.into());
        replies.start(QueryKind::SupportPlayers, Instant::now());
        whisper(&mut replies, "PLAYER_COUNT|0");
        for invalid in [
            "PLAYER_LIST_EMPTY",
            "PLAYER_COUNT|1|1|0|0",
            "PLAYER_COUNT|4097",
            "PLAYER|Rose|120|300",
        ] {
            replies.receive(&support(invalid));
        }
        replies.receive(&support("PLAYER_COUNT|1"));
        whisper(&mut replies, "PLAYER|Other|200|400");
        assert!(replies.players.is_none());
        replies.receive(&support("PLAYER|Rose|120|300"));
        let players = replies.players.as_ref().unwrap();
        let player = &players.rows[&CharacterName::parse("Rose").unwrap()];
        assert_eq!((player.level, player.job), (120, 300));
        assert!(replies.waiting().is_none());

        replies.start(QueryKind::SupportPlayers, Instant::now());
        replies.receive(&support("PLAYER_COUNT|0"));
        assert!(replies.players.as_ref().unwrap().rows.is_empty());
        assert!(replies.waiting().is_none());

        replies.start(QueryKind::SupportPlayers, Instant::now());
        whisper(&mut replies, "Failed: /support_players");
        assert!(replies.error.is_some());
        assert!(replies.waiting().is_none());
    }

    #[test]
    fn players_need_an_in_flight_refresh_ack_header_and_unique_typed_rows() {
        let mut replies = Replies::default();
        whisper(&mut replies, "PLAYER_LIST_EMPTY");
        replies.start(QueryKind::Players, Instant::now());
        whisper(&mut replies, "PLAYER_LIST_EMPTY");
        replies.receive(&ChatboxEvent::Say(
            "SERVER".into(),
            "Success: /players".into(),
            None,
        ));
        replies.receive(&ChatboxEvent::Whisper(
            "NotServer".into(),
            "Success: /players".into(),
        ));
        whisper(&mut replies, "PLAYER_COUNT|1|1|0|0");
        assert!(replies.players.is_none());
        whisper(&mut replies, "Success: /players");
        whisper(&mut replies, "PLAYER|Fake|100|5");
        whisper(&mut replies, "PLAYER_COUNT|2|1|0|1|unexpected");
        whisper(&mut replies, "PLAYER_COUNT|2|1|0|1");
        for malformed in [
            "PLAYER|Rose|5|100|extra",
            "PLAYER|--help|5|100",
            "PLAYER|Rose|five|100",
            "RATE|xp|100",
        ] {
            whisper(&mut replies, malformed);
        }
        whisper(&mut replies, "PLAYER|Rose|5|100");
        whisper(&mut replies, "PLAYER|Rose|6|100");
        assert!(replies.players.is_none());
        whisper(&mut replies, "PLAYER|Other|12|200");
        let players = replies.players.as_ref().unwrap();
        assert_eq!(players.rows.len(), 2);
        assert_eq!(
            players.rows[&CharacterName::parse("Rose").unwrap()].level,
            5
        );
        assert_eq!(players.counts.unknown_ip_sessions, 1);
        whisper(&mut replies, "PLAYER_LIST_EMPTY");
        assert_eq!(replies.players.as_ref().unwrap().rows.len(), 2);
    }

    #[test]
    fn rates_commit_only_a_complete_reply_and_time_out_without_retrying() {
        let mut replies = Replies::default();
        let now = Instant::now();
        replies.start(QueryKind::Rates, now);
        whisper(&mut replies, "RATE|xp|1");
        whisper(&mut replies, "Success: /rate list");
        assert!(replies.rates.is_none());
        whisper(&mut replies, "RATE|xp|500|extra");
        whisper(&mut replies, "RATE|unknown|10");
        for rate in Rate::ALL {
            whisper(&mut replies, &format!("RATE|{}|-1", rate.key()));
        }
        whisper(&mut replies, "Success: /players");
        assert!(replies.rates.is_none());
        whisper(&mut replies, "Success: /rate list");
        assert_eq!(replies.rates, Some([-1; Rate::ALL.len()]));
        replies.start(QueryKind::Players, now);
        replies.expire(now + REPLY_TIMEOUT);
        whisper(&mut replies, "Success: /players");
        whisper(&mut replies, "PLAYER_LIST_EMPTY");
        assert!(replies.players.is_none());
        assert!(replies.error.is_some());
        assert!(replies.waiting().is_none());
    }
}
