use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::Value;

use super::catalog::{Condition, Lesson, Signal};

const FIRST_OFFER_DELAY: Duration = Duration::from_secs(4);
const OFFER_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Serialize)]
pub(super) struct Progress {
    pub suggestions: bool,
    progress: BTreeMap<String, i64>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            suggestions: true,
            progress: BTreeMap::new(),
        }
    }
}

impl Progress {
    pub fn load(value: Value, lessons: &[Lesson]) -> Self {
        let mut saved = Self {
            suggestions: value.get("suggestions").and_then(Value::as_bool) != Some(false),
            ..Default::default()
        };
        for lesson in lessons {
            if let Some(step) = value
                .get("progress")
                .and_then(|progress| progress.get(&lesson.id))
                .and_then(Value::as_i64)
                .filter(|&step| step >= -1)
            {
                saved
                    .progress
                    .insert(lesson.id.clone(), step.min(lesson.steps.len() as i64));
            }
        }
        saved
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Status {
    New,
    Started(usize),
    Finished,
}

#[derive(Clone, Copy)]
pub(super) struct Active {
    pub lesson: usize,
    pub step: usize,
    pub checked: bool,
}

pub(super) struct Model {
    lessons: &'static [Lesson],
    pub saved: Progress,
    prompts: HashSet<Signal>,
    observed: HashSet<Signal>,
    pub active: Option<Active>,
    offered: Option<usize>,
    offer_at: Option<Instant>,
    joined: bool,
}

impl Model {
    pub fn new(lessons: &'static [Lesson], saved: Progress) -> Self {
        Self {
            lessons,
            saved,
            prompts: lessons.iter().filter_map(|lesson| lesson.prompt).collect(),
            observed: HashSet::new(),
            active: None,
            offered: None,
            offer_at: None,
            joined: false,
        }
    }

    pub fn world_ready(&mut self, now: Instant) {
        if !self.joined {
            self.joined = true;
            self.offer_at = Some(now + FIRST_OFFER_DELAY);
            self.observe(Signal::State(Condition::WorldJoined));
        }
    }

    pub fn set_suggestions(&mut self, enabled: bool) {
        self.saved.suggestions = enabled;
        self.offered = None;
    }

    pub fn status(&self, lesson: &Lesson) -> Status {
        match self.saved.progress.get(&lesson.id).copied() {
            Some(step) if step == lesson.steps.len() as i64 => Status::Finished,
            Some(step) if step >= 0 => Status::Started(step as usize),
            _ => Status::New,
        }
    }

    pub fn offer(&mut self, level: u32, now: Instant) -> Option<usize> {
        if !self.joined
            || !self.saved.suggestions
            || self.active.is_some()
            || level == 0
            || self.offer_at.is_none_or(|at| now < at)
        {
            return None;
        }
        let eligible = |lesson: &Lesson| {
            !lesson.web_only()
                && !self.saved.progress.contains_key(&lesson.id)
                && lesson.min_level.is_none_or(|min| level >= min)
                && lesson.max_level.is_none_or(|max| level <= max)
                && lesson.prompt.map_or(lesson.min_level.is_some(), |prompt| {
                    self.observed.contains(&prompt)
                })
        };
        if self.offered.is_none_or(|id| !eligible(&self.lessons[id])) {
            self.offered = self.lessons.iter().position(eligible);
        }
        self.offered
    }

    pub fn dismiss(&mut self, lesson: usize, now: Instant) {
        self.saved
            .progress
            .entry(self.lessons[lesson].id.clone())
            .or_insert(-1);
        self.offered = None;
        self.offer_at = Some(now + OFFER_INTERVAL);
    }

    pub fn start(&mut self, index: usize, from_offer: bool) {
        let lesson = &self.lessons[index];
        if lesson.web_only() {
            return;
        }
        let step = match self.status(lesson) {
            Status::Started(step) => step,
            _ => 0,
        };
        self.active = Some(Active {
            lesson: index,
            step,
            checked: false,
        });
        self.saved.progress.insert(lesson.id.clone(), step as i64);
        // A contextual offer for a visit may credit that visit. A manual start never does.
        if from_offer && self.offered == Some(index) {
            if let Some(signal @ Signal::Open(_)) = lesson.prompt {
                self.observe(signal);
            }
        }
        self.offered = None;
    }

    pub fn pause(&mut self, now: Instant) {
        self.active = None;
        self.offer_at = Some(now + OFFER_INTERVAL);
    }

    pub fn goal(&self) -> Option<Signal> {
        let active = self.active?;
        self.lessons[active.lesson].steps[active.step].goal()
    }

    pub fn observe(&mut self, signal: Signal) {
        if self.prompts.contains(&signal) {
            self.observed.insert(signal);
        }
        if self.goal() == Some(signal) {
            if let Some(active) = &mut self.active {
                active.checked = true;
            }
        }
    }

    pub fn advance(&mut self, skip: bool, now: Instant) -> bool {
        let Some(mut active) = self.active else {
            return false;
        };
        if self.goal().is_some() && !active.checked && !skip {
            return false;
        }
        let lesson = &self.lessons[active.lesson];
        active.step += 1;
        self.saved
            .progress
            .insert(lesson.id.clone(), active.step as i64);
        if active.step == lesson.steps.len() {
            self.pause(now);
        } else {
            active.checked = false;
            self.active = Some(active);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rosebrowser_features::guide::catalog::{lessons, Panel};

    fn index(id: &str) -> usize {
        lessons().iter().position(|lesson| lesson.id == id).unwrap()
    }

    #[test]
    fn offers_wait_for_join_and_cooldowns_respect_order_context_and_levels() {
        let now = Instant::now();
        let mut model = Model::new(lessons(), Progress::default());
        let first = index("first-steps");
        let map = index("using-the-map");
        assert_eq!(model.offer(8, now), None);
        model.world_ready(now);
        assert_eq!(model.offer(1, now + Duration::from_secs(3)), None);
        let ready = now + FIRST_OFFER_DELAY;
        assert_eq!(model.offer(0, ready), None);
        assert_eq!(model.offer(1, ready), Some(first));
        assert_eq!(model.offer(8, ready), Some(index("dungeon-finder")));
        model.observe(Signal::State(Condition::WorldMoved));
        assert_eq!(
            model.offer(8, ready),
            Some(index("dungeon-finder")),
            "visible offer remains stable"
        );
        assert_eq!(model.offer(2, ready), Some(first));
        model.dismiss(first, ready);
        assert_eq!(model.offer(2, ready + Duration::from_secs(19)), None);
        assert_eq!(model.offer(2, ready + OFFER_INTERVAL), Some(map));
        model.set_suggestions(false);
        assert_eq!(model.offer(2, ready + OFFER_INTERVAL), None);
    }

    #[test]
    fn only_a_current_goal_or_an_explicit_skip_advances_and_replay_starts_fresh() {
        let now = Instant::now();
        let mut model = Model::new(lessons(), Progress::default());
        let first = index("first-steps");
        let moved = Signal::State(Condition::WorldMoved);
        model.observe(moved);
        model.start(first, false);
        model.observe(Signal::Open(Panel::NpcChat));
        assert!(!model.advance(false, now));
        model.observe(moved);
        assert!(model.advance(false, now));
        assert!(!model.advance(false, now));
        assert!(model.advance(true, now));
        assert!(model.advance(false, now));
        assert_eq!(model.status(&lessons()[first]), Status::Finished);
        model.start(first, false);
        assert_eq!(model.active.unwrap().step, 0);
        assert!(!model.advance(false, now));
    }

    #[test]
    fn a_contextual_offer_credits_only_its_matching_open_goal() {
        let now = Instant::now();
        let mut model = Model::new(lessons(), Progress::default());
        let bank = index("bank-storage");
        model.world_ready(now);
        model.observe(Signal::Open(Panel::Bank));
        assert_eq!(model.offer(6, now + FIRST_OFFER_DELAY), Some(bank));
        model.start(bank, true);
        assert!(model.active.unwrap().checked);
        model.pause(now);
        model.start(bank, false);
        assert!(!model.active.unwrap().checked);
        assert_eq!(model.offer(6, now + OFFER_INTERVAL), None);
    }

    #[test]
    fn unobservable_goals_and_web_only_topics_are_not_auto_completed() {
        let now = Instant::now();
        let mut model = Model::new(lessons(), Progress::default());
        let lesson = index("try-on-equipment");
        model.start(lesson, false);
        assert!(!model.advance(false, now));
        assert!(model.advance(true, now));
        assert_eq!(model.status(&lessons()[lesson]), Status::Started(1));
        model.pause(now);
        let web_only = index("second-character");
        model.start(web_only, false);
        assert!(model.active.is_none());
        assert_eq!(model.status(&lessons()[web_only]), Status::New);
    }
}
