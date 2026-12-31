use super::{App, Chat, MemberNames};
impl App {
    /// Group members sorted by name, then phone number, with our id last.
    #[cfg(any(not(blood_text), feature = "demo", test))]
    fn standalone_list(&self, chat: &Chat) -> Vec<(String, String)> {
        let me = self.me.as_deref();
        let mut named = Vec::new();
        let mut numbers = Vec::new();
        for id in chat
            .participants
            .iter()
            .filter(|id| Some(id.as_str()) != me)
        {
            let name = self.display_name(id);
            if name.starts_with('+') || name == "Unknown" {
                numbers.push((id.clone(), name));
            } else {
                named.push((id.clone(), name));
            }
        }
        named.sort_by_cached_key(|(_, name)| name.trim_start_matches('~').to_lowercase());
        numbers.sort_by(|a, b| a.1.cmp(&b.1));
        named.extend(numbers);
        if let Some(me) = me
            && chat.participants.iter().any(|id| id == me)
        {
            named.push((me.to_owned(), "You".to_owned()));
        }
        named
    }

    /// Group members matching the active composer mention query.
    #[cfg(any(not(blood_text), feature = "demo", test))]
    fn standalone_candidates(&self, members: &MemberNames, query: &str) -> Vec<(String, String)> {
        let needle = query.trim().to_lowercase();
        let digits: String = query.chars().filter(char::is_ascii_digit).collect();
        members
            .list
            .iter()
            .filter(|(id, name)| {
                if self.me.as_deref() == Some(id) {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                name.trim_start_matches('~')
                    .to_lowercase()
                    .contains(&needle)
                    || (!digits.is_empty()
                        && id
                            .split('@')
                            .next()
                            .is_some_and(|user| user.contains(&digits)))
            })
            .cloned()
            .collect()
    }

    #[cfg(any(not(blood_text), feature = "demo", test))]
    fn standalone_subtitle(&self, chat: &Chat) -> String {
        let me = self.me.as_deref();
        let mut names = Vec::new();
        let mut numbers = Vec::new();
        for id in chat
            .participants
            .iter()
            .filter(|id| Some(id.as_str()) != me)
        {
            let name = self.display_name(id);
            if name.starts_with('+') || name == "Unknown" {
                numbers.push(name);
            } else {
                let name = name.trim_start_matches('~');
                names.push(name.split_whitespace().next().unwrap_or(name).to_owned());
            }
        }
        names.sort_by_cached_key(|name| name.to_lowercase());
        names.dedup();
        numbers.sort();
        numbers.dedup();
        names.extend(numbers);
        if chat.participants.iter().any(|id| Some(id.as_str()) == me) {
            names.push("You".to_owned());
        }
        names.join(", ")
    }
}
// The same revision that invalidates display names invalidates all index
// positions and normalized terms. Only capture display data already in memory.
#[derive(Debug, PartialEq)]
pub(super) struct Index {
    bytes: Vec<u8>,
    words: Vec<u64>,
    order: Vec<u64>,
}

impl Index {
    fn build(app: &App, chat: &Chat, engine: &crate::desktop_text::Engine) -> MemberNames {
        let mut bytes = Vec::new();
        let mut words = Vec::with_capacity(chat.participants.len() * 7);
        let mut items = Vec::with_capacity(chat.participants.len());
        for id in &chat.participants {
            let name = app.display_name(id);
            let stripped = name.trim_start_matches('~');
            let first = stripped.split_whitespace().next().unwrap_or(stripped);
            for field in [
                name.as_str(),
                &stripped.to_lowercase(),
                first,
                &first.to_lowercase(),
                id.split('@').next().unwrap_or_default(),
            ] {
                words.push(bytes.len() as u64);
                bytes.extend_from_slice(field.as_bytes());
            }
            words.push(bytes.len() as u64);
            words.push(u64::from(app.me.as_ref() == Some(id)));
            items.push((id.clone(), name));
        }
        let mut order = engine.project(3, &bytes, &words, "", &[], 1 + 2 * items.len());
        let n = order[0] as usize;
        // A subtitle entry selects the original label or its first word.
        let mut subtitle = String::new();
        for (position, entry) in order[n + 1..].iter().copied().enumerate() {
            let i = (entry / 2) as usize;
            let label = if entry & 1 != 0 {
                items[i].1.as_str()
            } else {
                let offset = 7 * i + 2;
                std::str::from_utf8(&bytes[words[offset] as usize..words[offset + 1] as usize])
                    .unwrap()
            };
            if position > 0 {
                subtitle.push_str(", ");
            }
            subtitle.push_str(label);
        }
        order.copy_within(1..=n, 0);
        order.truncate(n);
        let list = order
            .iter()
            .map(|&i| std::mem::take(&mut items[i as usize]))
            .collect();
        MemberNames {
            list,
            subtitle,
            index: Some(Self {
                bytes,
                words,
                order,
            }),
        }
    }
}

impl App {
    pub(super) fn resolve_members(&self, chat: &Chat) -> MemberNames {
        if let Some(engine) = crate::desktop_text::current() {
            let members = Index::build(self, chat, engine);
            #[cfg(feature = "demo")]
            assert!(
                members.list == self.standalone_list(chat)
                    && members.subtitle == self.standalone_subtitle(chat),
                "member projection differed"
            );
            return members;
        }
        #[cfg(any(not(blood_text), feature = "demo", test))]
        return MemberNames {
            list: self.standalone_list(chat),
            subtitle: self.standalone_subtitle(chat),
            index: None,
        };
        #[cfg(all(blood_text, not(any(feature = "demo", test))))]
        unreachable!("desktop text engine not installed")
    }

    /// Group members sorted by name, then number, with our ID last.
    pub fn participant_list(&self, chat: &Chat) -> Vec<(String, String)> {
        self.resolve_members(chat).list
    }

    /// Comma-separated names in a group conversation header.
    pub fn participant_names(&self, chat: &Chat) -> String {
        self.resolve_members(chat).subtitle
    }

    /// Group members matching the active composer mention query.
    pub fn mention_candidates(&mut self, chat: &Chat, query: &str) -> Vec<(String, String)> {
        if !chat.is_group() {
            return Vec::new();
        }
        let members = self.member_names(chat);
        if let Some(engine) = crate::desktop_text::current() {
            let index = members.index.as_ref().expect("desktop member index");
            let selected = engine.project(
                4,
                &index.bytes,
                &index.words,
                &query.trim().to_lowercase(),
                &index.order,
                index.order.len(),
            );
            let results = selected
                .into_iter()
                .map(|i| members.list[i as usize].clone())
                .collect::<Vec<_>>();
            #[cfg(feature = "demo")]
            assert!(
                results == self.standalone_candidates(&members, query),
                "member filtering differed"
            );
            return results;
        }
        #[cfg(any(not(blood_text), feature = "demo", test))]
        return self.standalone_candidates(&members, query);
        #[cfg(all(blood_text, not(any(feature = "demo", test))))]
        unreachable!("desktop text engine not installed")
    }
}
