use super::*;

/// The text `action` enters, which may be empty.
pub(super) fn text_param(action: &str, text: Option<&str>) -> Result<String, Failure> {
    text.map(str::to_owned).ok_or_else(|| {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!("{action} needs a \"text\" string"),
        )
    })
}

pub(super) fn method_name(method: Option<TextMethod>) -> Value {
    method
        .and_then(TextMethod::name)
        .map_or(Value::Null, Value::from)
}

/// How long `fill` reads back a field that shows other text than it entered
/// before it takes that text as what the field holds: on the iOS 26.5
/// Simulator a paste showed in the fixtures' fields 84 to 462 ms after
/// Command-V (task 10.23). The mirror reads the window of a field it pasted
/// or set text into again as soon as a frame changes after its last read,
/// until a read shows the field's text changed, and other windows, and a
/// field typed into, no sooner than its minimum interval after their last
/// read. Keys get the time they took to type on top ([`read_bound`]).
pub(super) const READ_BACK_MAX: Duration = Duration::from_secs(1);

/// How long after an entry that took `took` and went in by `method` a
/// read-back reads a field that does not show the text: [`READ_BACK_MAX`],
/// and for keys the time they took on top, since an app that takes keys
/// more slowly than they go in shows the last of them later the longer they
/// took, as on the site's recording run `type mobipilot.dev` read
/// "mobipilot.de" back once in five on a loaded host, where the keys go
/// one after the other and take longer the more the host is loaded
/// (pass-4-fixes, design D3).
pub(super) fn read_bound(took: Duration, method: Option<TextMethod>) -> Duration {
    if method == Some(TextMethod::KEYS) {
        READ_BACK_MAX + took
    } else {
        READ_BACK_MAX
    }
}

/// How long after an entry typed as keys a field must still show the text
/// before `fill` takes it: an app that owns its field's value, as a
/// controlled React Native `TextInput`, can set it again between the keys
/// and after them. The settle's quiet window; agent-device holds typed text
/// 0.2 s.
pub(super) const READ_BACK_HOLD: Duration = DEFAULT_QUIET_WINDOW;

/// How long after an entry by `method` a field must still show the text
/// before `fill` takes it: [`READ_BACK_HOLD`] after keys, and nothing after
/// text that went in in one piece, pasted on a Simulator or set directly on
/// Android, which leaves an app that sets its field's value again no keys
/// to interleave with.
pub(super) fn hold_after(method: Option<TextMethod>) -> Duration {
    if method == Some(TextMethod::KEYS) {
        READ_BACK_HOLD
    } else {
        Duration::ZERO
    }
}

/// How often a read-back looks at the field; the mirror applies what the
/// target reports and reads what falls due in between.
pub(super) const READ_BACK_SLICE: Duration = Duration::from_millis(10);

/// How often a read-back or an emptying that has not yet seen its text
/// reads the field's window again: an accessibility tree can show the last
/// key's text after the last frame change, which no re-read then waits for
/// but the mirror's one-second poll.
pub(super) const READ_BACK_POLL: Duration = Duration::from_millis(50);

/// The characters a secure field shows for each of its own: the bullet iOS
/// and Android show, and the black circle of some Android fonts.
pub(super) const MASKS: [char; 2] = ['\u{2022}', '\u{25CF}'];

/// How a field shows the text `fill` entered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shown {
    /// As the text itself.
    Text,
    /// As as many mask characters, a secure field's.
    Length,
}

impl Shown {
    fn name(self) -> &'static str {
        match self {
            Shown::Text => "text",
            Shown::Length => "length",
        }
    }
}

/// How a field whose element is named `name` and that shows `value`
/// compares with the `text` `fill` entered: as the text; as an empty read
/// of a field named as the text, since the Simulator's reader leaves out a
/// value that repeats the placeholder; or as as many mask characters, a
/// secure field's, some of them perhaps showing the text's own. `None` is
/// other text.
pub(super) fn compare(value: Option<&str>, name: &str, text: &str) -> Option<Shown> {
    let value = value.unwrap_or_default();
    if value == text || (value.is_empty() && text == name) {
        return Some(Shown::Text);
    }
    let mask = |c: char| MASKS.contains(&c);
    let masked = value.chars().count() == text.chars().count()
        && value.chars().any(mask)
        && value
            .chars()
            .zip(text.chars())
            .all(|(shown, typed)| shown == typed || mask(shown));
    masked.then_some(Shown::Length)
}

/// Where an entry puts its text in a field: in place of what the field
/// holds, as `fill` enters it, or where the caret is, after what it holds
/// unless the field selected it, as `type` enters keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Placed {
    Over,
    After,
}

/// How a field whose element is named `name`, which showed `before` before
/// `type` entered `text`, shows it once it shows `value` (real-app-fixes,
/// design D3): as the text after what it held, or as the text alone, which
/// replaced what the field selected or a placeholder, as [`compare`] takes
/// it; as as many mask characters as it held and the text has, a secure
/// field's, some perhaps showing their own; or as the words the entry
/// changed, which spell the text, as [`compare_name`] compares a name, for
/// keys that went in between words. `None` is other text.
pub(super) fn compare_typed(
    value: Option<&str>,
    before: Option<&str>,
    name: &str,
    text: &str,
) -> Option<Shown> {
    let (shown, held) = (value.unwrap_or_default(), before.unwrap_or_default());
    if shown == format!("{held}{text}") {
        return Some(Shown::Text);
    }
    if let Some(compared) = compare(value, name, text) {
        return Some(compared);
    }
    let mask = |c: char| MASKS.contains(&c);
    let whole: Vec<char> = held.chars().chain(text.chars()).collect();
    let masked = shown.chars().count() == whole.len()
        && shown.chars().any(mask)
        && shown
            .chars()
            .zip(whole)
            .all(|(shown, entered)| shown == entered || mask(shown));
    if masked {
        return Some(Shown::Length);
    }
    compare_name(shown, held, text)
}

/// Where a read-back took what a field shows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// The field's own value.
    Value,
    /// Its descendants' values or texts, joined in order.
    Descendants,
    /// Its accessible name, which changed with the entry.
    Name,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Value => "value",
            Source::Descendants => "descendants",
            Source::Name => "name",
        }
    }
}

/// What a field shows, for a read-back.
#[derive(Debug, PartialEq)]
pub(super) enum Reading {
    /// Its own value, `None` for none.
    Own(Option<String>),
    /// What its descendants show, their values or texts joined in order.
    Below(String),
    /// Its accessible name, which is not the name it had before the entry.
    Name(String),
    /// Nothing: no value of its own, nothing below it, and its name as it
    /// was before the entry.
    Nothing,
}

/// Whether `value`, the own value of a field that is not a text field,
/// shows the text `fill` entered, `text`, the field's value having been
/// `reference` in the reading the read-back compares with, the one after
/// the emptying or before the entry, or none to compare with (design D56):
/// a value that is no placeholder, as long as the text at least and more
/// than separators and empty boxes' dashes, and that changed with the
/// entry. On the sixth production-app run the code step's node showed "4" with
/// the keyboard up, a single box's placeholder or the last digit an
/// emptying left, which the read-back took for what the field held where
/// the node's name spelled the code.
pub(super) fn value_shown(value: &str, reference: Option<&str>, text: &str) -> bool {
    let placeholder = spelled(value).is_empty() || value.chars().count() < text.chars().count();
    !placeholder && reference.is_none_or(|held| held != value)
}

/// What `element` shows, for a read-back (design D33), the text `fill`
/// entered being `text`: its own value when it is a text field, whose empty
/// value the platform reports as none, or when its value shows the text,
/// one that changed with the entry and is no placeholder ([`value_shown`],
/// design D56); else its descendants' values or texts, joined in the order
/// of the full listing, as a React Native code input built of boxes keeps
/// its characters in its boxes' texts; else its accessible name when it is
/// not the name it had in the reading compared with, `before`'s, as a React
/// Native code input that spells its digits in its name (design D39); else
/// nothing. A name that did not change is a label, never compared.
/// `before` holds that reading's name and value, the value `None` before
/// any entry, when nothing changed with one yet.
pub(super) fn reading(
    target: &mut Attached,
    element: &Element,
    (name, value): (&str, Option<&str>),
    text: &str,
) -> Result<Reading, Failure> {
    let text_field = matches!(element.role, Role::Textbox | Role::Searchbox);
    let own = element.value.as_deref().is_some_and(|shown| {
        if text_field {
            !shown.is_empty()
        } else {
            value_shown(shown, value, text)
        }
    });
    if own || text_field {
        return Ok(Reading::Own(element.value.clone()));
    }
    let listing = target.mirror.snapshot(&SnapshotOptions::full())?;
    let below = shown_below(&listing.elements, element.id);
    Ok(if !below.is_empty() {
        Reading::Below(below)
    } else if element.name != name {
        Reading::Name(element.name.clone())
    } else {
        Reading::Nothing
    })
}

/// Whether `c` separates the characters a name spells: a space, a comma, or
/// a dash or an underscore, which code fields show in their empty boxes
/// (design D43).
pub(super) fn separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | '-' | '_' | '\u{2010}'..='\u{2015}' | '\u{2212}')
}

/// `text` without its separators.
pub(super) fn spelled(text: &str) -> String {
    text.chars().filter(|&c| !separator(c)).collect()
}

/// The words of `name`, the runs of characters between separators, as byte
/// ranges.
pub(super) fn words(name: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (at, c) in name.char_indices() {
        match (separator(c), start) {
            (true, Some(from)) => {
                out.push((from, at));
                start = None;
            }
            (false, None) => start = Some(at),
            _ => {}
        }
    }
    if let Some(from) = start {
        out.push((from, name.len()));
    }
    out
}

/// The words of `name` and how many of them it shares with `before`, the
/// name the field had before an entry, at its start and at its end: the
/// words between are the part the entry changed (design D43).
pub(super) fn shared(name: &str, before: &str) -> (Vec<(usize, usize)>, usize, usize) {
    let (after, was) = (words(name), words(before));
    let same = |a: &(usize, usize), b: &(usize, usize)| name[a.0..a.1] == before[b.0..b.1];
    let lead = after
        .iter()
        .zip(&was)
        .take_while(|(a, b)| same(a, b))
        .count();
    let room = after.len().min(was.len()) - lead;
    let tail = after
        .iter()
        .rev()
        .zip(was.iter().rev())
        .take(room)
        .take_while(|(a, b)| same(a, b))
        .count();
    (after, lead, tail)
}

/// The part of `name` that an entry changed from `before`, the name the
/// field had before it (design D43): what lies between the words the two
/// names share at their start and those they share at their end, from the
/// first word that differs to the last. Empty when the entry only took
/// words away.
pub(super) fn changed_part<'a>(name: &'a str, before: &str) -> &'a str {
    let (after, lead, tail) = shared(name, before);
    match after[lead..after.len() - tail] {
        [(from, to)] => &name[from..to],
        [(from, _), .., (_, to)] => &name[from..to],
        [] => "",
    }
}

/// How a field whose name is `name`, `before` before the entry, shows the
/// `text` `fill` entered (design D43): as the text when the part of the name
/// the entry changed spells it, both without their separators, as a code
/// field names its boxes, a dash for each empty one, before its label. That
/// part takes in the words next to it that the names share when they spell
/// the text with it, which the entry wrote again: a code entered over one it
/// starts as. Never the whole name for its own sake, and never by length: a
/// part of bullets, one for each character, tells nothing but how many
/// there are.
pub(super) fn compare_name(name: &str, before: &str, text: &str) -> Option<Shown> {
    let (after, lead, tail) = shared(name, before);
    let want = spelled(text);
    let spells = |from: usize, to: usize| {
        after[from..to]
            .iter()
            .map(|&(a, b)| &name[a..b])
            .collect::<String>()
            == want
    };
    let end = after.len() - tail;
    (0..=lead)
        .rev()
        .any(|from| (end..=after.len()).any(|to| spells(from, to)))
        .then_some(Shown::Text)
}

/// What a field whose name is `name`, `before` before the entry, holds, as a
/// mismatch names it: the part of the name the entry changed, or only its
/// bullets when it spells nothing else, so the message names them by their
/// number, as it names a masked value.
pub(super) fn held_in_name(name: &str, before: &str) -> String {
    let part = changed_part(name, before);
    let letters = spelled(part);
    if !letters.is_empty() && letters.chars().all(|c| MASKS.contains(&c)) {
        letters
    } else {
        part.to_owned()
    }
}

/// What the elements of a full listing below the element `id` show, in
/// order: each one's value, else the name of a text, or of a node without
/// traits, that has nothing listed below it.
pub(super) fn shown_below(elements: &[Element], id: ElementId) -> String {
    let Some(at) = elements.iter().position(|element| element.id == id) else {
        return String::new();
    };
    let depth = elements[at].depth;
    let below: Vec<&Element> = elements[at + 1..]
        .iter()
        .take_while(|element| element.depth > depth)
        .collect();
    let mut shown = String::new();
    for (k, element) in below.iter().enumerate() {
        let leaf = below
            .get(k + 1)
            .is_none_or(|next| next.depth <= element.depth);
        match element.value.as_deref().filter(|value| !value.is_empty()) {
            Some(value) => shown.push_str(value),
            None if leaf && matches!(element.role, Role::Text | Role::Generic) => {
                shown.push_str(&element.name);
            }
            None => {}
        }
    }
    shown
}

/// What a read-back found in the field.
#[derive(Debug, PartialEq)]
pub(super) enum ReadBack {
    /// It shows the text as `held`, read from `from`, which the read-back
    /// took `after` the entry.
    Shown {
        shown: Shown,
        from: Source,
        after: Duration,
        held: Option<String>,
    },
    /// It showed other text, `held`, `None` for none, read from `from`, until
    /// the read-back's bound, `after` the entry; `short` when that text is
    /// the start of what keys would have left in the field ([`shorter`]).
    Other {
        held: Option<String>,
        from: Source,
        after: Duration,
        short: bool,
    },
    /// It showed nothing to read back, neither a value nor anything below
    /// it, and the read-back stopped looking `after` the entry.
    Unreadable { after: Duration },
    /// It left the screen before it showed the text.
    Gone,
}

/// Whether the replica shows the screen as the app has held it since
/// `hold`: its latest read began at or after `hold`, or `hold` has passed
/// and nothing changed since that read began, neither the tree nor, when
/// `rereads` says windows that send no change events are read again as
/// frames change, a frame.
pub(super) fn held(stamps: &Timestamps, hold: Instant, now: Instant, rereads: bool) -> bool {
    let Some(read) = stamps.last_read else {
        return false;
    };
    if read.started >= hold {
        return true;
    }
    let changed = (rereads && stamps.last_frame_change.is_some_and(|at| at > read.started))
        || stamps.last_tree_change.is_some_and(|at| at > read.finished);
    now >= hold && !changed
}

/// Whether `held`, what a field shows, is the start of `expected` and
/// shorter than it, each character the expected one or a mask character,
/// as a secure field shows its own.
pub(super) fn starts(held: &str, expected: &str) -> bool {
    held.chars().count() < expected.chars().count()
        && held
            .chars()
            .zip(expected.chars())
            .all(|(shown, typed)| shown == typed || MASKS.contains(&shown))
}

/// Whether a field reading `reading` after keys `text` placed as `placed`
/// shows the start of what the keys would have left, as when the last keys
/// have not landed: the start of the text, in place of what the field held,
/// or after `before`, its name and value before the entry, for keys `type`
/// placed after what it held; for a field read through its name, the part
/// of its name the entry changed, separators left out.
pub(super) fn shorter(
    reading: &Reading,
    text: &str,
    placed: Placed,
    before: (&str, Option<&str>),
) -> bool {
    match reading {
        Reading::Own(value) => {
            let value = value.as_deref().unwrap_or_default();
            let after = format!("{}{text}", before.1.unwrap_or_default());
            starts(value, text) || (placed == Placed::After && starts(value, &after))
        }
        Reading::Below(below) => starts(below, text),
        Reading::Name(name) => starts(&spelled(&held_in_name(name, before.0)), &spelled(text)),
        Reading::Nothing => false,
    }
}

/// What a fill reads back: the field a ref names, with what identifies it
/// should the app put a new node in its place ([`Identity`]), or the node
/// an identifier names that takes no text itself, whose tap gave the focus
/// to an input outside the tree (design D44).
pub(super) enum Field {
    Ref(Ref, Identity),
    Node(Selector),
}

/// What identifies a field once the app has put a new node in its place,
/// which leaves the ref that named it stale: its identifier and role, else
/// its bounds and role (real-app-fixes, task 5.5). On the second pass on
/// real apps a sheet's title field took a new node with the same
/// identifier, role and bounds while `fill` entered its text, every element
/// of the sheet taking a new ref, and the read-back, which followed the
/// ref, said the field had left the screen.
pub(super) struct Identity {
    pub(super) identifier: Option<String>,
    pub(super) role: Role,
    pub(super) bounds: Rect,
}

impl Identity {
    fn of(element: &Element) -> Identity {
        Identity {
            identifier: element.identifier.clone(),
            role: element.role,
            bounds: element.bounds,
        }
    }

    /// Whether `element` is the field this identifies.
    fn names(&self, element: &Element) -> bool {
        element.role == self.role
            && match &self.identifier {
                Some(identifier) => element.identifier.as_ref() == Some(identifier),
                None => element.bounds == self.bounds,
            }
    }
}

impl Field {
    /// The field `element` is, which `reference` names.
    fn named(reference: Ref, element: &Element) -> Field {
        Field::Ref(reference, Identity::of(element))
    }

    /// The element as the replica shows it now: the one the ref names, or
    /// once the ref is stale the first of the full listing that the field's
    /// identity names; `None` once it is gone.
    fn element(&self, target: &mut Attached) -> Result<Option<Element>, Failure> {
        match self {
            Field::Ref(reference, identity) => match target.mirror.resolve(*reference) {
                Ok(element) => Ok(Some(element)),
                Err(MirrorError::StaleRef { .. }) => {
                    let listing = target.mirror.snapshot(&SnapshotOptions::full())?;
                    Ok(listing
                        .elements
                        .into_iter()
                        .find(|element| identity.names(element)))
                }
                Err(error) => Err(error.into()),
            },
            Field::Node(selector) => {
                match target
                    .mirror
                    .wait(selector, Condition::Appear, Duration::ZERO)
                {
                    Ok(outcome) => Ok(outcome.element),
                    Err(MirrorError::WaitTimeout { .. }) => Ok(None),
                    Err(error) => Err(error.into()),
                }
            }
        }
    }

    /// The ref replies name the field by, if it has one.
    fn reference(&self) -> Option<Ref> {
        match self {
            Field::Ref(reference, _) => Some(*reference),
            Field::Node(_) => None,
        }
    }

    /// Follows the field to its twin once its ref is stale, the field the
    /// app rebuilt in its place (`Mirror::twin`, design D3 of
    /// action-verdicts), whose ref `session`'s refs gain; says which ref it
    /// left, `None` while the ref names the field, when it has no twin, and
    /// for a node.
    fn follow(&mut self, target: &mut Attached, session: &str) -> Option<Ref> {
        let Field::Ref(stale, _) = *self else {
            return None;
        };
        if !matches!(
            target.mirror.resolve(stale),
            Err(MirrorError::StaleRef { .. })
        ) {
            return None;
        }
        let twin = target.mirror.twin(stale)?;
        let reference = twin.reference?;
        target.session(session).seen.insert(reference);
        *self = Field::named(reference, &twin);
        Some(stale)
    }
}

/// Follows `field` to its twin once its ref is stale ([`Field::follow`]),
/// which `resolved` then names beside `named`, the ref the request named
/// the field by, when it named one.
pub(super) fn follow_field(
    target: &mut Attached,
    session: &str,
    field: &mut Field,
    (named, resolved): (Option<Ref>, &mut Option<Resolved>),
) {
    if field.follow(target, session).is_none() {
        return;
    }
    if let (Some(stale), Some(twin)) = (named, field.reference()) {
        *resolved = Some(Resolved { stale, twin });
    }
}

/// Reads back `field` after an entry by `method` that took `took` and ended
/// at `entered`, from what it shows ([`reading`]): until the field shows
/// `text` and has held it since the hold after that method ends
/// ([`hold_after`]), which after text that went in in one piece takes the
/// first read that shows it, or until it has shown other text up to the
/// read-back's bound after the entry, [`READ_BACK_MAX`] and for keys the
/// time they took ([`read_bound`]), the mirror reading it again as reads
/// fall due meanwhile. What the field shows at the bound stands, said to be
/// shorter than the keys would have left when it is their start
/// ([`shorter`]). A field that shows nothing to read back once
/// the screen has held still since a settle's quiet window after the entry
/// ([`READ_BACK_HOLD`]) is unreadable. `before` is the field's name and
/// value in the reading compared with, as the emptying left them or before
/// the entry (see [`reading`]); its value, for keys `type` placed after what
/// the field held, is what the text adds to ([`compare_typed`]). What the
/// field holds is its value, what lies below it, or the part of its name the
/// entry changed.
pub(super) fn read_back(
    target: &mut Attached,
    field: &Field,
    text: &str,
    (entered, took, method, placed): (Instant, Duration, Option<TextMethod>, Placed),
    before: (&str, Option<&str>),
) -> Result<ReadBack, Failure> {
    let hold = entered + hold_after(method);
    let quiet = entered + READ_BACK_HOLD;
    let deadline = entered + read_bound(took, method);
    loop {
        // A frame the last keys changed is read at once, not a minimum
        // re-read interval after the read before.
        target.mirror.reread_now()?;
        target.mirror.poll_every(READ_BACK_POLL)?;
        let Some(element) = field.element(target)? else {
            return Ok(ReadBack::Gone);
        };
        let reading = reading(target, &element, before, text)?;
        let now = Instant::now();
        let after = now.saturating_duration_since(entered);
        let rereads = target.mirror.next_wakeup().is_some();
        let stamps = target.mirror.timestamps();
        let (shown, from, held_now) = match &reading {
            Reading::Own(value) => (
                match placed {
                    Placed::Over => compare(value.as_deref(), &element.name, text),
                    Placed::After => compare_typed(value.as_deref(), before.1, &element.name, text),
                },
                Source::Value,
                value.clone(),
            ),
            Reading::Below(below) => (
                compare(Some(below), &element.name, text),
                Source::Descendants,
                Some(below.clone()),
            ),
            Reading::Name(name) => (
                compare_name(name, before.0, text),
                Source::Name,
                Some(held_in_name(name, before.0)),
            ),
            Reading::Nothing => (None, Source::Value, None),
        };
        match (shown, reading) {
            (Some(shown), _) if now >= deadline || held(&stamps, hold, now, rereads) => {
                return Ok(ReadBack::Shown {
                    shown,
                    from,
                    after,
                    held: held_now,
                });
            }
            (None, Reading::Nothing) if now >= deadline || held(&stamps, quiet, now, rereads) => {
                return Ok(ReadBack::Unreadable { after });
            }
            (None, reading) if now >= deadline => {
                let keys = method == Some(TextMethod::KEYS);
                return Ok(ReadBack::Other {
                    held: held_now,
                    from,
                    after,
                    short: keys && shorter(&reading, text, placed, before),
                });
            }
            _ => {}
        }
        let until = if now < hold { hold } else { deadline };
        target
            .mirror
            .run_until((now + READ_BACK_SLICE).min(until))?;
    }
}

/// Whether `fill` types `text` as keys on a target of `class`: a Simulator
/// types a text of at most 32 characters that a US keyboard types and
/// pastes any other (`simulator::TextMethod::resolve`); a physical iPhone's
/// runner sets the text of a field that holds some, and Android sets it.
pub(super) fn typed_as_keys(class: TargetClass, text: &str) -> bool {
    #[cfg(feature = "simulator")]
    {
        class == TargetClass::Simulator
            && !text.is_empty()
            && simulator::TextMethod::Auto.resolve(text) == simulator::TextMethod::Keyboard
    }
    // The rule is the Simulator driver's (`simulator::TextMethod`): a daemon
    // built without it types no keys, as for a fake Simulator.
    #[cfg(not(feature = "simulator"))]
    {
        let _ = (class, text);
        false
    }
}

/// Where `field` holds text that keys `fill` types replace, when it holds
/// any and the text goes in as keys ([`typed_as_keys`]), so that `fill`
/// empties it first (design D49): its own value, unless a field that is not
/// a text field shows a placeholder there ([`value_shown`]), what lies below
/// it, or, for a field known only by its name, a name that spells the text
/// already, where keys over the field would leave the name as it was and
/// nothing to read back. `None` for a field that holds nothing, for a
/// paste, and for a field gone.
pub(super) fn held_text(
    target: &mut Attached,
    field: &Field,
    text: &str,
) -> Result<Option<Source>, Failure> {
    if !typed_as_keys(target.info.class, text) {
        return Ok(None);
    }
    let Some(element) = field.element(target)? else {
        return Ok(None);
    };
    Ok(
        match reading(target, &element, (&element.name, None), text)? {
            Reading::Own(value) => value
                .is_some_and(|value| !value.is_empty())
                .then_some(Source::Value),
            Reading::Below(_) => Some(Source::Descendants),
            Reading::Name(_) | Reading::Nothing => {
                let want = spelled(text);
                (!want.is_empty() && spelled(&element.name).contains(&want)).then_some(Source::Name)
            }
        },
    )
}

/// How long `fill` waits, once it has emptied a field, for the replica to
/// show it empty before its keys go out (design D49), as long as the
/// Simulator's own wait for an empty read (task 4.5): a field that never
/// reads empty, as one that formats what it holds, gets the keys at the
/// bound.
pub(super) const EMPTY_WAIT: Duration = Duration::from_secs(1);

/// Waits until the replica shows `field`, emptied at `at`, empty where it
/// held its text, as `source` says: its value empty, nothing below it, or
/// its name other than `before`, a value that shows no text `text` would be
/// aside ([`value_shown`]); at most [`EMPTY_WAIT`]. Returns the field's name
/// and value then, the reading the read-back compares with (designs D49
/// and D56).
pub(super) fn emptied(
    target: &mut Attached,
    field: &Field,
    (at, source): (Instant, Source),
    (before, text): (&str, &str),
) -> Result<(String, Option<String>), Failure> {
    let deadline = at + EMPTY_WAIT;
    loop {
        // The delete changes a frame at once; reading then, rather than a
        // minimum re-read interval after the read before, shows the field
        // empty 50 to 360 ms sooner.
        target.mirror.reread_now()?;
        target.mirror.poll_every(READ_BACK_POLL)?;
        let Some(element) = field.element(target)? else {
            return Ok((before.to_owned(), None));
        };
        let empty = match reading(target, &element, (before, None), text)? {
            Reading::Own(value) => value.is_none_or(|value| value.is_empty()),
            Reading::Below(_) => false,
            Reading::Name(_) => true,
            Reading::Nothing => source != Source::Name,
        };
        let now = Instant::now();
        if empty || now >= deadline {
            return Ok((element.name, element.value));
        }
        target
            .mirror
            .run_until((now + READ_BACK_SLICE).min(deadline))?;
    }
}

/// How long `fill` waits on iOS, from the tap that focused a field, for the
/// keyboard's window to show in the replica before it enters the text all
/// the same: a field with an input view of its own shows no keyboard
/// (design D34).
pub(super) const KEYBOARD_WAIT: Duration = Duration::from_secs(1);

/// How often that wait looks at the replica; the mirror applies what the
/// target reports and reads what falls due in between.
pub(super) const KEYBOARD_SLICE: Duration = Duration::from_millis(10);

/// Whether the replica shows a keyboard's window over the screen: an
/// input-method window that cuts what a stroke may go through
/// (`Mirror::uncovered`), as one does that shows what the keyboard draws.
pub(in crate::handlers) fn keyboard_up(target: &mut Attached) -> Result<bool, Failure> {
    let screen = screen(target)?;
    Ok(target.mirror.uncovered(screen, None).keyboard)
}

/// Whether a hardware keyboard serves the input a tap gave the focus, so
/// that it takes keys at once and no keyboard will show (design D52): the
/// replica shows a keyboard window that draws nothing
/// (`Mirror::keys_hidden`), as iOS keeps the keyboard's window, its keys
/// below the screen, while one serves the input in focus, and `field`, the
/// field the tap was for, shows the focus; for an input the tree does not
/// show, `field` being `None`, the window alone tells. On the fifth
/// production-app run, with the Simulator's hardware keyboard connected, `fill`
/// waited out its second for keys that never showed, and the node of the
/// code step that holds no field was refused for want of a keyboard.
pub(super) fn served_without_keys(target: &mut Attached, field: Option<Ref>) -> bool {
    target.mirror.keys_hidden()
        && field.is_none_or(|field| {
            target
                .mirror
                .resolve(field)
                .is_ok_and(|element| element.focused)
        })
}

/// Whether the tap made at `tapped` has given the focus as far as the
/// replica tells: `field`, the field the tap was for, shows it; a field
/// that takes no text itself, as a code field named by its boxes, or an
/// input the tree does not show, `field` being `None`, cannot, and a read
/// begun after the tap stands for it.
pub(super) fn focus_taken(target: &mut Attached, tapped: Instant, field: Option<Ref>) -> bool {
    let read_since = target
        .mirror
        .timestamps()
        .last_read
        .is_some_and(|read| read.started >= tapped);
    match field.map(|field| target.mirror.resolve(field)) {
        Some(Ok(element)) if matches!(element.role, Role::Textbox | Role::Searchbox) => {
            element.focused
        }
        Some(Ok(_)) | None => read_since,
        Some(Err(_)) => false,
    }
}

/// Gets the field `reference` names, which `given` names, ready for text on
/// iOS (design D34): a field without the focus is
/// tapped, and the text waits until the replica shows the keyboard's window,
/// or a keyboard window that draws nothing while the field has the focus, a
/// hardware keyboard serving it (design D52), or, once a keyboard window
/// drawing no keys has been seen, the focus alone (design D57), at most
/// [`KEYBOARD_WAIT`] from the tap ([`keyboard_within`]). In the production-app smoke test the first keys typed into a
/// just-focused field were lost in 3 of 8 runs while the Simulator's
/// keyboard slid in; a paste is Command-V, a key too, so text waits
/// whichever way it goes in. A field with the focus pays nothing.
/// The tap goes where the field is in view, as a
/// click's does ([`sight`]).
pub(super) fn ready_keyboard(
    target: &mut Attached,
    reference: Ref,
    given: &str,
) -> Result<(), Failure> {
    let element = target.mirror.resolve(reference)?;
    if element.focused {
        return Ok(());
    }
    let aimed = Target::Ref(reference);
    tap_to_focus(target, (&element, Some(reference)), given, aimed, "fill")?;
    Ok(())
}

/// Taps `element`, which `given` names, as `aimed`, to give the focus to
/// `field`, the field it is or holds, as `action`, the command, does; on iOS
/// waits, as [`ready_keyboard`] does, until the replica shows the keyboard's
/// window, or one that draws nothing while the field has the focus, at most
/// [`KEYBOARD_WAIT`] from the tap.
pub(super) fn tap_to_focus(
    target: &mut Attached,
    (element, field): (&Element, Option<Ref>),
    given: &str,
    aimed: Target,
    action: &str,
) -> Result<(), Failure> {
    let tapped = tap_for_text(target, element, given, aimed, action)?;
    if target.info.platform == Platform::Ios {
        keyboard_within(target, tapped, field)?;
    }
    Ok(())
}

/// Taps `element`, which `given` names, as `aimed`, where it is in view, as
/// a click does ([`sight`]), for text that `action`, the command, enters;
/// says when.
pub(super) fn tap_for_text(
    target: &mut Attached,
    element: &Element,
    given: &str,
    mut aimed: Target,
    action: &str,
) -> Result<Instant, Failure> {
    sight(target, action, element, given, &mut aimed)?;
    let tapped = Instant::now();
    let outcome = target.mirror.act(&Action::Tap {
        target: aimed,
        hold: None,
    })?;
    if !outcome.accepted {
        return Err(rejected("tap that focuses the field"));
    }
    Ok(tapped)
}

/// Waits until the replica shows the keyboard's window, at most
/// [`KEYBOARD_WAIT`] from `tapped`, or a keyboard window that draws nothing
/// while `field`, the field the tap gave the focus, shows it, or, for an
/// input the tree does not show, at once ([`served_without_keys`]); whether
/// one came. Once a wait has seen a keyboard window that draws no keys, and
/// until one sees a keyboard with keys, the wait ends at the focus
/// ([`focus_taken`], design D57): under a hardware keyboard a number pad
/// brings up no keyboard window at all, and the sixth production-app run's code
/// fill waited out the second there.
pub(super) fn keyboard_within(
    target: &mut Attached,
    tapped: Instant,
    field: Option<Ref>,
) -> Result<bool, Failure> {
    let deadline = tapped + KEYBOARD_WAIT;
    loop {
        target.mirror.pump()?;
        if keyboard_up(target)? {
            target.keys_hidden_seen = false;
            return Ok(true);
        }
        if target.mirror.keys_hidden() {
            target.keys_hidden_seen = true;
        }
        if served_without_keys(target, field)
            || (target.keys_hidden_seen && focus_taken(target, tapped, field))
        {
            return Ok(true);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        target
            .mirror
            .run_until((now + KEYBOARD_SLICE).min(deadline))?;
    }
}

/// Taps `node`, which `given` names and `selector` found, a node that takes
/// no text, holds no field and has no ref, for text that `action`, the
/// command, enters, and waits until the keyboard is up, at most
/// [`KEYBOARD_WAIT`] from the tap (design D44), or a keyboard window that
/// draws nothing comes up, a hardware keyboard serving the input the tap
/// focused (design D52): on the third production-app run's second visit to the
/// code step, the code input's view held nothing, the app's input not in
/// the tree, and a tap on the view gave that input the focus. Fails with
/// `invalid_argument`, as an entry into a node that takes no text does,
/// when no keyboard comes up, and when a field the tree shows has the focus
/// after the tap, as the keyboard then serves that field.
pub(super) fn raise_keyboard(
    target: &mut Attached,
    (node, selector): (&Element, &Selector),
    given: &str,
    action: &str,
) -> Result<(), Failure> {
    let aimed = Target::Point(node.bounds.center());
    let tapped = tap_for_text(target, node, given, aimed, action)?;
    let refused = |why: String| {
        Failure::new(
            code::INVALID_ARGUMENT,
            format!(
                "{selector} matches a {} that takes no text and holds no field, {why}",
                node.role
            ),
        )
    };
    if !keyboard_within(target, tapped, None)? {
        return Err(refused(format!(
            "and no keyboard came up within {} ms of a tap on it",
            KEYBOARD_WAIT.as_millis()
        )));
    }
    if let Some(focused) = focused_field(target)? {
        return Err(refused(format!(
            "and after a tap on it the keyboard serves the {} {:?}, which has the focus",
            focused.role, focused.name
        )));
    }
    Ok(())
}

/// The field the tree shows with the focus, from the full listing: a text
/// or search field marked focused, which the keyboard serves; `None` when
/// the tree shows none, as for an input outside it.
pub(super) fn focused_field(target: &mut Attached) -> Result<Option<Element>, Failure> {
    let listing = target.mirror.snapshot(&SnapshotOptions::full())?;
    Ok(listing
        .elements
        .into_iter()
        .find(|element| element.focused && matches!(element.role, Role::Textbox | Role::Searchbox)))
}

/// How long `fill` waits, once it has tapped to close iOS's edit menu, for
/// the replica to show the menu gone.
pub(super) const MENU_WAIT: Duration = Duration::from_secs(1);

/// Closes iOS's edit menu when the replica shows one up once `fill` has
/// read back its paste into `field` (design D55): the tap on the field in
/// focus that readies a paste opens the menu, and a paste that lands
/// nothing leaves it up over the screen, as on the sixth production-app run,
/// where Command was lost. A tap on the field near its left end closes
/// it, as a tap on the field in focus does on the Simulator, the caret
/// going to the field's start, away from a clear button at its right end;
/// on a field in focus without the menu that tap would open it, so it goes
/// only once the read-back has ended and the replica shows the menu.
/// Waits at most [`MENU_WAIT`] for the menu to go.
pub(super) fn close_edit_menu(target: &mut Attached, field: &Field) -> Result<(), Failure> {
    if target.info.platform != Platform::Ios || target.mirror.edit_menu().is_none() {
        return Ok(());
    }
    let Some(element) = field.element(target)? else {
        return Ok(());
    };
    let Some(reach) = target
        .mirror
        .visibility(element.id)
        .and_then(|seen| seen.reachable)
    else {
        return Ok(());
    };
    let at = Point::new(
        reach.left + mirror::REACH_FLOOR.min(reach.width()) / 2.0,
        reach.center().y,
    );
    let outcome = target.mirror.act(&Action::Tap {
        target: Target::Point(at),
        hold: None,
    })?;
    if !outcome.accepted {
        return Err(rejected("tap that closes the edit menu"));
    }
    let deadline = Instant::now() + MENU_WAIT;
    loop {
        target.mirror.pump()?;
        let now = Instant::now();
        if target.mirror.edit_menu().is_none() || now >= deadline {
            return Ok(());
        }
        target
            .mirror
            .run_until((now + KEYBOARD_SLICE).min(deadline))?;
    }
}

/// The warning of an entry that an identifier `given` named through `node`,
/// a node that takes no text and holds no field, a tap on which brought the
/// keyboard up (design D44).
pub(super) fn raised(given: &str, node: &Element) -> String {
    format!(
        "{given} ({} {:?}) takes no text and holds no field, so the text went where a tap on it put the focus, carried by the keyboard it brought up",
        node.role, node.name
    )
}

/// Enters `text` into the field `into` names, or the focused field, as
/// `method` asks; says the method the target used.
pub(super) fn enter(
    target: &mut Attached,
    into: Option<Ref>,
    text: &str,
    method: TextMethod,
) -> Result<Option<TextMethod>, Failure> {
    let outcome = target.mirror.act(&Action::Text {
        text: text.to_owned(),
        into,
        method,
    })?;
    if !outcome.accepted {
        return Err(rejected("text; fill takes a text field"));
    }
    Ok(outcome.method)
}

/// How `fill` entered its text by `method` on a target of `class`, as
/// messages say: in one piece, a Simulator pastes it, a physical iPhone's
/// runner sets the field's value and Android sets it directly.
pub(super) fn entered_by(class: TargetClass, method: Option<TextMethod>) -> &'static str {
    if method == Some(TextMethod::KEYS) {
        return "typed the text";
    }
    match class {
        TargetClass::Simulator => "pasted the text",
        TargetClass::IosDevice => "set the text through the runner",
        TargetClass::AndroidEmulator | TargetClass::AndroidDevice => "set the text directly",
    }
}

/// What a field showing `value` holds, as messages name it.
pub(super) fn described(value: Option<&str>) -> String {
    match value.filter(|value| !value.is_empty()) {
        None => "nothing".to_owned(),
        Some(value) if value.chars().all(|c| MASKS.contains(&c)) => {
            format!("{} masked characters", value.chars().count())
        }
        Some(value) => format!("{value:?}"),
    }
}

/// Why a fill's text was not verified, as its reply's `reason` says: the
/// field showed neither a value nor anything below it.
pub(super) const NO_VALUE_TO_READ: &str = "no_value_to_read";

/// What a fill's read-back concluded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Check {
    /// The field showed the text as `shown`, read from `from`, `after` the
    /// entry.
    Verified {
        shown: Shown,
        from: Source,
        after: Duration,
    },
    /// The field showed nothing to read back; the read-back stopped looking
    /// `after` the entry.
    Unverified { after: Duration },
    /// The field was not read back: an empty fill on Android, or a field that
    /// left the screen.
    Skipped,
}

/// A fill's reply: the field as `given`, the `text` as the request gave it,
/// the field's ref, null for a node without one, the method the text the
/// field holds went in by, what the read-back concluded and how long after
/// the entry, and whether `fill` entered the text again. `verified` is how
/// the field showed the text, `false` when it showed nothing to read back
/// (`reason` says so), and null when it was not read back; `readFrom` is
/// where the read-back took it from.
pub(super) fn filled(
    given: &str,
    text: &str,
    reference: Option<Ref>,
    method: Option<TextMethod>,
    check: Check,
    retried: bool,
) -> Success {
    let (verified, from, reason, after) = match check {
        Check::Verified { shown, from, after } => (
            Value::from(shown.name()),
            Value::from(from.name()),
            Value::Null,
            Some(after),
        ),
        Check::Unverified { after } => (
            Value::Bool(false),
            Value::Null,
            Value::from(NO_VALUE_TO_READ),
            Some(after),
        ),
        Check::Skipped => (Value::Null, Value::Null, Value::Null, None),
    };
    Success::new(json!({
        "filled": given,
        "text": text,
        "ref": reference_json(reference),
        "method": method_name(method),
        "verified": verified,
        "readFrom": from,
        "reason": reason,
        "readBackMs": after.map(millis),
        "retried": retried,
    }))
}

/// Gets `field`, which an identifier `given` named through `holder`, a node
/// that takes no text around it, ready for text, and says which field to
/// enter the text into: a field with an area takes a tap of its own, as any
/// field does ([`ready_keyboard`] on iOS); one without an area, as a React
/// Native code input's, which a tap cannot reach, takes the tap on the
/// node around it, and the text as the field in focus (design D39), as a
/// click on the node and a `type` did in the production-app run.
pub(super) fn ready_held(
    target: &mut Attached,
    (field, holder): (&Element, &Element),
    given: &str,
    action: &str,
) -> Result<Option<Ref>, Failure> {
    let reference = field.reference;
    if !field.bounds.is_empty() {
        if action == "fill"
            && target.info.platform == Platform::Ios
            && let Some(reference) = reference
        {
            ready_keyboard(target, reference, given)?;
        }
        return Ok(reference);
    }
    if !field.focused {
        let aimed = Target::Point(holder.bounds.center());
        tap_to_focus(target, (holder, field.reference), given, aimed, action)?;
    }
    Ok(None)
}

/// The warning of an entry into `field` that an identifier `given` named
/// through the node around it.
pub(super) fn held_field(given: &str, field: &Element) -> String {
    let reference = field
        .reference
        .map(|r| format!(" @{r}"))
        .unwrap_or_default();
    format!(
        "{given} takes no text itself, so the text went into the {} {:?}{reference} it holds",
        field.role, field.name
    )
}

/// The warning of `action`, `fill` or `type`, whose field `given` showed
/// nothing to read back.
pub(super) fn unreadable(given: &str, action: &str) -> String {
    format!(
        "{given} shows neither a value nor anything below it, so {action} could not read its text back; a screenshot shows what it holds"
    )
}

/// The failure of a fill of `text` whose field `given` holds `value` after
/// `fill` entered the text as `tries` say: the message names both, the text
/// by its length where the field shows nothing or mask characters, as a
/// secure field does.
pub(super) fn mismatch(
    given: &str,
    reference: Option<Ref>,
    text: &str,
    value: Option<&str>,
    tries: &str,
) -> Failure {
    let masked =
        value.is_some_and(|value| !value.is_empty() && value.chars().all(|c| MASKS.contains(&c)));
    let entered = if value.is_some_and(|value| !value.is_empty()) && !masked {
        format!("{text:?}")
    } else {
        format!("{} characters", text.chars().count())
    };
    Failure::new(
        TEXT_MISMATCH,
        format!(
            "{given} holds {} where fill entered {entered}, after it {tries}; a field that limits or formats its text shows it so: take a snapshot to see the field, then fill it again or go on if it holds what you meant",
            described(value)
        ),
    )
    .with_data(json!({"ref": reference_json(reference), "value": value, "masked": masked}))
}

/// Fills the field the request names: enters the text, typed or pasted as
/// the target chooses, and reads the field back, holding typed text
/// [`READ_BACK_HOLD`] and taking text that went in in one piece from the
/// first read that shows it, from the field's value or, for a field without
/// one, through its descendants, or through its name when the entry changed
/// it (see [`reading`]). An identifier that names a node taking no text
/// around exactly one field fills that field, which the reply's warning
/// names (see [`ready_held`]); one that names such a node holding no field
/// and without a ref taps it and, once the keyboard is up, enters the text
/// where the tap put the focus and reads it back through the node (see
/// [`raise_keyboard`]). A field that shows other
/// text gets the text again in one piece, pasted on a Simulator, set through
/// the runner on a physical iPhone and set directly on Android, and is read
/// back again, iOS's edit menu that paste left up closed after
/// (see [`close_edit_menu`]); a field that still shows
/// other text fails the fill with `text_mismatch`. A field that shows
/// nothing to read back, neither a value nor anything below it, leaves the
/// fill unverified, with a warning, and gets the text once. On Android an
/// empty field reads as its hint, so an empty fill there is not read back.
/// On iOS a field without the focus is focused first and gets its text once
/// the keyboard is up (see [`ready_keyboard`]). A stale ref fills the twin
/// it stands for, which the reply names (`aim::Resolved`).
pub(in crate::handlers) fn fill(
    target: &mut Attached,
    call: &Call,
    args: &::wire::Fill,
) -> Outcome {
    let session = call.session.as_str();
    let mut text = text_param("fill", args.text.as_deref())?;
    // --no-submit: a line break typed as keys presses the field's return key.
    let removed = if args.no_submit {
        let before = text.chars().count();
        text.retain(|c| c != '\n' && c != '\r');
        before - text.chars().count()
    } else {
        0
    };
    let given = needed("fill", "target", &args.target)?;
    let aim = Aim::parse(given)?;
    let (aimed, mut resolved) = aim::text_ref(
        target,
        session,
        (&aim, given, "fill"),
        timeout(&args.timeout, call)?,
    )?;
    let named = match aim {
        Aim::Ref(reference) => Some(reference),
        Aim::Select(_) | Aim::Exact(_) => None,
    };
    let filled = fill_into(
        target,
        (session, given, &text),
        aimed,
        (named, &mut resolved),
    );
    filled.map(|filled| {
        let filled = aim::with_resolved(filled, resolved);
        if removed == 0 {
            return filled;
        }
        let note = format!(
            "--no-submit removed {removed} line break(s) from the text, so the field's return key was not pressed"
        );
        let warning = Some(match filled.warning.clone() {
            Some(other) => format!("{other}; {note}"),
            None => note,
        });
        filled.warn(warning)
    })
}

/// Fills the field `aimed` stands for, which `given` named, with `text`,
/// as [`fill`] does, in `session`; `resolved` names the twin the field's
/// ref stood for, beside `named`, the ref the request gave, when it gave
/// one.
pub(super) fn fill_into(
    target: &mut Attached,
    (session, given, text): (&str, &str, &str),
    aimed: TextTarget,
    (named, resolved): (Option<Ref>, &mut Option<Resolved>),
) -> Outcome {
    let (platform, class) = (target.info.platform, target.info.class);
    let (mut field, into, held) = match aimed {
        TextTarget::Within(reference, holder) => {
            let field = target.mirror.resolve(reference)?;
            let into = ready_held(target, (&field, &holder), given, "fill")?;
            (
                Field::named(reference, &field),
                into,
                Some(held_field(given, &field)),
            )
        }
        TextTarget::Field(reference) => {
            let field = Field::named(reference, &target.mirror.resolve(reference)?);
            if platform == Platform::Ios {
                ready_keyboard(target, reference, given)?;
            }
            (field, Some(reference), None)
        }
        TextTarget::Raising(node, selector) => {
            raise_keyboard(target, (&node, &selector), given, "fill")?;
            (Field::Node(selector), None, Some(raised(given, &node)))
        }
    };
    // The tap that readied the field can have put it in a new node, as a
    // map app's search field took one once that tap raised its card: the
    // text goes into its twin (design D3 of action-verdicts).
    let follows = into.is_some();
    follow_field(target, session, &mut field, (named, &mut *resolved));
    let into = if follows { field.reference() } else { None };
    let mut reference = field.reference();
    // The reading a read-back compares a changed name and value with
    // (designs D39 and D56).
    let mut before: (String, Option<String>) = field
        .element(target)?
        .map(|element| (element.name, element.value))
        .unwrap_or_default();
    let note = |warning: Option<String>| match (held.clone(), warning) {
        (Some(held), Some(warning)) => Some(format!("{held}; {warning}")),
        (held, warning) => held.or(warning),
    };
    // Keys go into an emptied field, the one the emptying gave the focus,
    // and the read-back compares with the field as the emptying left it
    // (design D49).
    let mut keys_into = into;
    if let Some(source) = held_text(target, &field, text)? {
        enter(target, into, "", TextMethod::AUTO)?;
        before = emptied(target, &field, (Instant::now(), source), (&before.0, text))?;
        keys_into = None;
    }
    let before = (before.0.as_str(), before.1.as_deref());
    let entering = Instant::now();
    let first = if typed_as_keys(class, text) && text.chars().count() > TYPE_CHUNK {
        type_in_chunks(target, &field, keys_into, text, before)?
    } else {
        enter(target, keys_into, text, TextMethod::AUTO)?
    };
    let entered = Instant::now();
    let took = entered - entering;
    if text.is_empty() && platform == Platform::Android {
        return Ok(filled(given, text, reference, first, Check::Skipped, false).warn(note(None)));
    }
    let gone =
        |by: &str| format!("{given} left the screen after fill {by}, so it could not be read back");
    let read = read_back(
        target,
        &field,
        text,
        (entered, took, first, Placed::Over),
        before,
    )?;
    let value = match read {
        ReadBack::Shown {
            shown, from, after, ..
        } => {
            let check = Check::Verified { shown, from, after };
            return Ok(filled(given, text, reference, first, check, false).warn(note(None)));
        }
        ReadBack::Unreadable { after } => {
            let check = Check::Unverified { after };
            return Ok(filled(given, text, reference, first, check, false)
                .warn(note(Some(unreadable(given, "fill")))));
        }
        ReadBack::Gone => {
            return Ok(filled(given, text, reference, first, Check::Skipped, false)
                .warn(note(Some(gone(entered_by(class, first))))));
        }
        ReadBack::Other { held, .. } => held,
    };
    let first_by = entered_by(class, first);
    follow_field(target, session, &mut field, (named, &mut *resolved));
    let into = if follows { field.reference() } else { None };
    reference = field.reference();
    let entering = Instant::now();
    let second = match enter(target, into, text, TextMethod::DIRECT) {
        Ok(second) => second,
        Err(failure) => {
            let tries = format!(
                "{first_by}, and entering it again in one piece failed: {}",
                failure.message
            );
            return Err(mismatch(given, reference, text, value.as_deref(), &tries));
        }
    };
    let entered = Instant::now();
    let took = entered - entering;
    let second_by = entered_by(class, second);
    let again = || {
        let it = second_by.replacen("the text", "it", 1);
        format!(
            "{given} showed {} after fill {first_by}, so fill {it} instead",
            described(value.as_deref())
        )
    };
    let read = read_back(
        target,
        &field,
        text,
        (entered, took, second, Placed::Over),
        before,
    )?;
    close_edit_menu(target, &field)?;
    match read {
        ReadBack::Shown {
            shown, from, after, ..
        } => {
            let check = Check::Verified { shown, from, after };
            Ok(filled(given, text, reference, second, check, true).warn(note(Some(again()))))
        }
        ReadBack::Unreadable { after } => {
            let check = Check::Unverified { after };
            let warning = format!("{}; {}", again(), unreadable(given, "fill"));
            Ok(filled(given, text, reference, second, check, true).warn(note(Some(warning))))
        }
        ReadBack::Gone => {
            let warning = format!("{}; {}", again(), gone(second_by));
            Ok(filled(given, text, reference, second, Check::Skipped, true)
                .warn(note(Some(warning))))
        }
        ReadBack::Other { held: still, .. } => {
            let tries = if first_by == second_by {
                format!("{first_by} twice")
            } else {
                format!(
                    "{first_by}, then {}",
                    second_by.replacen("the text", "it", 1)
                )
            };
            Err(mismatch(given, reference, text, still.as_deref(), &tries))
        }
    }
}

/// How many characters `fill` types between two read-backs of the field on a
/// Simulator. A React Native field takes its keys through the app's
/// JavaScript thread; on a busy host or a slow screen keys are lost, doubled
/// or land out of order (a title typed "Qupport errrhandling chek"), and
/// typing all of a long text before looking, then pasting it, lost the
/// paste's keys as well. Checking every chunk finds the loss where it
/// happens and repeats only the part that is missing.
const TYPE_CHUNK: usize = 8;

/// How many times [`type_in_chunks`] clears the field and starts again
/// with half the chunk after a chunk landed other than its text, before it
/// leaves the field to `fill`'s read-back and its paste.
const TYPE_RESTARTS: usize = 2;

/// How many times a chunk that landed as the start of what it should be is
/// completed with its missing characters.
const TYPE_COMPLETIONS: usize = 2;

/// Types `text` as keys into `field`, `TYPE_CHUNK` characters at a time,
/// reading the field back after each: a field that shows the start of what
/// it should gets the missing characters, one that shows other text is
/// emptied and typed again in smaller chunks. A field that cannot be read
/// gets the rest of the text at once, as before. When the retries are used
/// up the field is left as it is: `fill` reads it back and enters the text
/// in one piece, its last resort. Returns the method the first keys went in
/// by.
fn type_in_chunks(
    target: &mut Attached,
    field: &Field,
    into: Option<Ref>,
    text: &str,
    before: (&str, Option<&str>),
) -> Result<Option<TextMethod>, Failure> {
    let chars: Vec<char> = text.chars().collect();
    let slice = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let mut chunk = TYPE_CHUNK;
    let (mut done, mut restarts) = (0, 0);
    let mut method = None;
    let mut first = true;
    while done < chars.len() {
        let end = (done + chunk).min(chars.len());
        let began = Instant::now();
        let entered = if first {
            enter(target, into, &slice(done, end), TextMethod::AUTO)?
        } else {
            enter(target, None, &slice(done, end), TextMethod::KEYS)?
        };
        if first {
            method = entered;
            first = false;
            // A target that took the chunk other than as keys has no keys
            // to lose: the rest goes in at once.
            if entered != Some(TextMethod::KEYS) {
                if end < chars.len() {
                    enter(target, None, &slice(end, chars.len()), TextMethod::KEYS)?;
                }
                return Ok(method);
            }
        }
        let (mut at, mut took, mut entered) = (Instant::now(), began.elapsed(), entered);
        let (want, mut completions) = (slice(0, end), 0);
        loop {
            match read_back(
                target,
                field,
                &want,
                (at, took, entered, Placed::Over),
                before,
            )? {
                ReadBack::Shown { .. } => {
                    done = end;
                    break;
                }
                ReadBack::Other {
                    held: Some(held), ..
                } if want.starts_with(&held) && completions < TYPE_COMPLETIONS => {
                    // Only the end is missing: type it.
                    completions += 1;
                    let began = Instant::now();
                    entered = enter(target, None, &want[held.len()..], TextMethod::KEYS)?;
                    (at, took) = (Instant::now(), began.elapsed());
                }
                ReadBack::Other {
                    held: Some(held), ..
                } if !held.eq_ignore_ascii_case(&want) && restarts < TYPE_RESTARTS => {
                    // A key lost or moved: empty the field, type it again smaller.
                    restarts += 1;
                    enter(target, None, "", TextMethod::AUTO)?;
                    emptied(
                        target,
                        field,
                        (Instant::now(), Source::Value),
                        (before.0, text),
                    )?;
                    chunk = (chunk / 2).max(2);
                    done = 0;
                    break;
                }
                ReadBack::Unreadable { .. } | ReadBack::Gone => {
                    if end < chars.len() {
                        enter(target, None, &slice(end, chars.len()), TextMethod::KEYS)?;
                    }
                    return Ok(method);
                }
                // Out of retries, or the field rewrote the text (a capital, a
                // correction): `fill` reads it back and decides.
                ReadBack::Other { .. } => return Ok(method),
            }
        }
    }
    Ok(method)
}

/// How long `keyboard hide` waits for the keyboard to go after each way it
/// tries.
const HIDE_WAIT: Duration = Duration::from_millis(800);

/// What `keyboard hide` tries on iOS once Escape has left the keyboard up,
/// each time checking it went, and never Return, which could submit a form:
/// a tap on empty space, which dismisses it where the screen's scroll view
/// does, then a short drag down, which a sheet or a scroll view that
/// dismisses on drag takes. Each attempt is added to `tried`; returns the
/// last one when it hid the keyboard. Android's Back needs no other way.
pub(in crate::handlers) fn hide_keyboard_otherwise(
    target: &mut Attached,
    tried: &mut Vec<String>,
) -> Result<Option<String>, Failure> {
    if target.info.platform != Platform::Ios {
        return Ok(None);
    }
    let area = {
        let screen = screen(target)?;
        target.mirror.uncovered(screen, None).area
    };
    let mut strokes = Vec::new();
    if let Some(point) = neutral_point(target, area) {
        strokes.push((
            format!("a tap on empty space at {point}"),
            Action::Tap {
                target: Target::Point(point),
                hold: None,
            },
        ));
    }
    // Whether a drag hides the keyboard depends on what lies under it (a
    // sheet's content takes it, a field or a button does not), so it is
    // tried at three heights.
    for row in [0.55, 0.4, 0.7] {
        let (from, to) = stroke(area, Direction::Down, 80.0);
        let dy = area.top + area.height() * row - from.y;
        let (from, to) = (Point::new(from.x, from.y + dy), Point::new(to.x, to.y + dy));
        strokes.push((
            format!("a short swipe down from {from}"),
            Action::Swipe {
                from,
                to,
                duration: Duration::from_millis(300),
                release: Release::Moving,
            },
        ));
    }
    for (name, action) in strokes {
        let outcome = target.mirror.act(&action)?;
        tried.push(name.clone());
        if !outcome.accepted {
            continue;
        }
        // A sheet or a scroll view hides the keyboard as it settles, up to
        // a second after the stroke.
        let deadline = Instant::now() + HIDE_WAIT;
        while Instant::now() < deadline {
            target
                .mirror
                .run_until(Instant::now() + Duration::from_millis(100))?;
            target.mirror.reread_now()?;
            // The keyboard's window sends no change events and its going
            // may change no frame the replica sees: read it again.
            target.mirror.poll_every(READ_BACK_POLL)?;
            target.catch_up()?;
            if !keyboard_up(target)? {
                return Ok(Some(name));
            }
        }
    }
    Ok(None)
}

/// A point of `area`, which lies above the keyboard, where a tap touches
/// nothing a finger can act on: no element that is actionable or takes text
/// lies under it, found on a grid below the status bar.
fn neutral_point(target: &mut Attached, area: Rect) -> Option<Point> {
    let (width, height) = (area.width(), area.height());
    [0.45, 0.3, 0.6, 0.15, 0.75]
        .into_iter()
        .flat_map(|row| [0.5, 0.2, 0.8].map(|column| (column, row)))
        .map(|(column, row)| Point::new(area.left + width * column, area.top + height * row))
        .filter(|point| point.y >= area.top + 60.0)
        .find(|&point| {
            target.mirror.hit(point).is_none_or(|hit| {
                !hit.actionable && !matches!(hit.role, Role::Textbox | Role::Searchbox)
            })
        })
}

/// Why `type` did not read its text back, as its reply's `reason` says: no
/// field in the tree has the focus (real-app-fixes, design D3).
pub(super) const NO_FOCUSED_FIELD: &str = "no_focused_field";

/// Why `type` did not verify its text, as its reply's `reason` says: the
/// field holds the start of what the keys would have left, at the
/// read-back's bound (pass-4-fixes, design D3).
pub(super) const SHORTER_THAN_TYPED: &str = "shorter_than_typed";

/// A type's reply (real-app-fixes, design D3): the text as the request gave
/// it, under `typed`; the field's ref, null for the focused field and for a
/// node holding none; the method the keys went in by; and what the
/// read-back of the field found, as `fill`'s reply has it: `text`, what the
/// field holds; `verified`, how it showed the text added to what it held,
/// `false` when it showed other text or nothing (`reason`: `text_mismatch`,
/// `shorter_than_typed` for the start of what the keys would have left,
/// `no_value_to_read`), and null when it was not read back (`reason`:
/// `no_focused_field` when no field in the tree had the focus); `readFrom`;
/// `readBackMs`.
pub(super) fn typed(
    text: &str,
    reference: Option<Ref>,
    method: Option<TextMethod>,
    read: Option<&ReadBack>,
    unread: Option<&str>,
) -> Success {
    let (held, verified, from, reason, after) = match read {
        Some(ReadBack::Shown {
            shown,
            from,
            after,
            held,
        }) => (
            held.clone(),
            Value::from(shown.name()),
            Value::from(from.name()),
            Value::Null,
            Some(*after),
        ),
        Some(ReadBack::Other {
            held,
            from,
            after,
            short,
        }) => (
            held.clone(),
            Value::Bool(false),
            Value::from(from.name()),
            Value::from(if *short {
                SHORTER_THAN_TYPED
            } else {
                TEXT_MISMATCH
            }),
            Some(*after),
        ),
        Some(ReadBack::Unreadable { after }) => (
            None,
            Value::Bool(false),
            Value::Null,
            Value::from(NO_VALUE_TO_READ),
            Some(*after),
        ),
        Some(ReadBack::Gone) | None => (None, Value::Null, Value::Null, unread.into(), None),
    };
    Success::new(json!({
        "typed": text,
        "ref": reference_json(reference),
        "method": method_name(method),
        "text": held,
        "verified": verified,
        "readFrom": from,
        "reason": reason,
        "readBackMs": after.map(millis),
    }))
}

/// Types the request's text as keys into the field it names, or into the
/// focused one, and reads that field back as `fill` does (real-app-fixes,
/// design D3): the field the keys went into, or without a target the field
/// the tree shows with the focus, holding typed text [`READ_BACK_HOLD`],
/// the text verified once the field shows it added to what it held. A field
/// that shows other text, as one that dropped keys, is named in a warning
/// that advises `fill`: `type` adds to what a field holds, so typing the
/// text again would double it. With no field in the tree holding the focus
/// the text goes where the focus is and is not read back, a warning saying
/// so; nor is an empty text. An identifier takes the field inside a view,
/// or the keyboard a view brings up, and a stale ref the twin it stands
/// for, as `fill`'s do.
pub(in crate::handlers) fn type_text(
    target: &mut Attached,
    call: &Call,
    args: &::wire::TypeText,
) -> Outcome {
    let session = call.session.as_str();
    let text = text_param("type", args.text.as_deref())?;
    let delay = super::super::bounded("delay", arg("delay", &args.delay)?.unwrap_or(0))?;
    // The field the keys go into, as the request names it, and the one the
    // read-back reads, with how warnings name it.
    let mut resolved = None;
    let (into, named, read, warning) = match args.target.as_deref() {
        Some(given) => {
            let aim = Aim::parse(given)?;
            let wait = timeout(&args.timeout, call)?;
            let (aimed, resolution) = aim::text_ref(target, session, (&aim, given, "type"), wait)?;
            resolved = resolution;
            match aimed {
                TextTarget::Within(reference, holder) => {
                    let field = target.mirror.resolve(reference)?;
                    let into = ready_held(target, (&field, &holder), given, "type")?;
                    let read = (Field::named(reference, &field), given.to_owned());
                    (
                        into,
                        Some(reference),
                        Some(read),
                        Some(held_field(given, &field)),
                    )
                }
                TextTarget::Field(reference) => {
                    let field = Field::named(reference, &target.mirror.resolve(reference)?);
                    let read = (field, given.to_owned());
                    (Some(reference), Some(reference), Some(read), None)
                }
                TextTarget::Raising(node, selector) => {
                    raise_keyboard(target, (&node, &selector), given, "type")?;
                    let warning = raised(given, &node);
                    (
                        None,
                        None,
                        Some((Field::Node(selector), given.to_owned())),
                        Some(warning),
                    )
                }
            }
        }
        None => {
            target.catch_up()?;
            let read = focused_field(target)?.and_then(|field| {
                let named = if field.name.is_empty() {
                    format!("the focused {}", field.role)
                } else {
                    format!("the focused {} {:?}", field.role, field.name)
                };
                field
                    .reference
                    .map(|reference| (Field::named(reference, &field), named))
            });
            (None, None, read, None)
        }
    };
    let before: (String, Option<String>) = match &read {
        Some((field, _)) => field
            .element(target)?
            .map(|element| (element.name, element.value))
            .unwrap_or_default(),
        None => Default::default(),
    };
    if args.verify_each
        && (read.is_none()
            || before.1.is_none()
            || before
                .1
                .as_deref()
                .is_some_and(|v| !v.is_empty() && v.chars().all(|c| "•●*".contains(c))))
    {
        return Err(Failure::new(
            code::INVALID_ARGUMENT,
            "--verify-each requires a readable unmasked field value before typing; no text was sent; use paced type and inspect the result for hidden OTP boxes",
        ));
    }
    let delay = if args.verify_each && delay.is_zero() {
        Duration::from_millis(80)
    } else {
        delay
    };
    let entering = Instant::now();
    let mut method = None;
    if delay.is_zero() || text.is_empty() {
        let outcome = target.mirror.act(&Action::Text {
            text: text.clone(),
            into,
            method: TextMethod::KEYS,
        })?;
        if !outcome.accepted {
            return Err(rejected(
                "text; type takes a text field or the focused field",
            ));
        }
        method = outcome.method;
    } else {
        let mut prefix = String::new();
        for (index, character) in text.chars().enumerate() {
            if index > 0 {
                target.mirror.run_until(Instant::now() + delay)?;
            }
            // Focus once: OTP inputs may move focus or replace their node after every digit.
            let outcome = target.mirror.act(&Action::Text {
                text: character.to_string(),
                into: (index == 0).then_some(into).flatten(),
                method: TextMethod::KEYS,
            })?;
            if !outcome.accepted {
                return Err(rejected(
                    "text; type takes a text field or the focused field",
                ));
            }
            method = outcome.method;
            if args.verify_each {
                let previous = format!("{}{}", before.1.as_deref().unwrap_or_default(), prefix);
                prefix.push(character);
                let field = &read.as_ref().unwrap().0;
                for attempt in 0..2 {
                    let checked = read_back(
                        target,
                        field,
                        &prefix,
                        (Instant::now(), Duration::ZERO, method, Placed::After),
                        (&before.0, before.1.as_deref()),
                    )?;
                    match checked {
                        ReadBack::Shown { .. } => break,
                        ReadBack::Other {
                            held: Some(actual), ..
                        } if attempt == 0 && actual == previous => {
                            let retry = target.mirror.act(&Action::Text {
                                text: character.to_string(),
                                into: None,
                                method: TextMethod::KEYS,
                            })?;
                            if !retry.accepted {
                                return Err(rejected("character retry"));
                            }
                        }
                        other => {
                            let value = match other {
                                ReadBack::Other { held, .. } => held,
                                _ => None,
                            };
                            return Err(Failure::new(
                                TEXT_MISMATCH,
                                format!(
                                    "could not verify character {}; stopped before sending later characters; inspect the field before continuing",
                                    index + 1
                                ),
                            )
                            .with_data(json!({"value": value})));
                        }
                    }
                }
            }
        }
    }
    let entered = Instant::now();
    let took = entered - entering;
    let note = |read_back: Option<String>| match (warning.clone(), read_back) {
        (Some(warning), Some(read_back)) => Some(format!("{warning}; {read_back}")),
        (warning, read_back) => warning.or(read_back),
    };
    let Some((field, given)) = read.filter(|_| !text.is_empty()) else {
        let unread = (!text.is_empty()).then_some(NO_FOCUSED_FIELD);
        let warning = unread.map(|_| {
            "no field in the tree has the focus, so type could not read back where its text went; take a snapshot or a screenshot to see it".to_owned()
        });
        let success = typed(&text, named, method, None, unread).warn(note(warning));
        return Ok(aim::with_resolved(success, resolved));
    };
    let before = (before.0.as_str(), before.1.as_deref());
    let mut read = read_back(
        target,
        &field,
        &text,
        (entered, took, method, Placed::After),
        before,
    )?;
    // Verified by default: an entry that left a readable, unmasked field
    // exactly as it was put nothing in, so entering it once more cannot
    // double the text. A partly entered text is never typed again.
    let mut retried = false;
    if !args.no_verify
        && !args.verify_each
        && delay.is_zero()
        && let ReadBack::Other { held, .. } = &read
        && before.1.unwrap_or_default() == held.as_deref().unwrap_or_default()
        && !held
            .as_deref()
            .is_some_and(|h| !h.is_empty() && h.chars().all(|c| "•●*".contains(c)))
    {
        let again = Instant::now();
        let outcome = target.mirror.act(&Action::Text {
            text: text.clone(),
            into,
            method: TextMethod::KEYS,
        })?;
        if outcome.accepted {
            retried = true;
            read = read_back(
                target,
                &field,
                &text,
                (again, Instant::now() - again, outcome.method, Placed::After),
                before,
            )?;
        }
    }
    let warning = match &read {
        ReadBack::Shown { .. } => None,
        ReadBack::Other {
            held,
            after,
            short: true,
            ..
        } => Some(format!(
            "{given} holds {} where type typed {text:?}, shorter than typed: no more of the text showed within {:.0} ms of the keys, a key lost or the field limiting its length; type adds to what a field holds, so it does not type again: fill the field to replace what it holds",
            described(held.as_deref()),
            millis(*after)
        )),
        ReadBack::Other { held, .. } => Some(format!(
            "{given} holds {} where type typed {text:?}: a key was lost, or the field limits or formats its text; type adds to what a field holds, so it does not type again: fill the field to replace what it holds",
            described(held.as_deref())
        )),
        ReadBack::Unreadable { .. } => Some(unreadable(&given, "type")),
        ReadBack::Gone => Some(format!(
            "{given} left the screen after type typed the text, so it could not be read back"
        )),
    };
    let mut success = typed(&text, named, method, Some(&read), None);
    if retried {
        success.data["retried"] = true.into();
    }
    let success = success.warn(note(warning));
    Ok(aim::with_resolved(success, resolved))
}
