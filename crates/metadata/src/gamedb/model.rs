//! The published GameDB schema and the fields Heronite can faithfully map.

use std::collections::{BTreeMap, HashSet};

use chrono::{Datelike, NaiveDate};
use heronite_data::age_rating::{self, AgeRating, RatingSystem};
use heronite_data::models::{CollectionGameMetadata, LocalGameMeta};
use heronite_data::num::JsNum;
use serde::{Deserialize, Serialize};

use super::ID;
use crate::igdb::igdb_image_url;
use crate::store_media::{shots::MAX_SHOTS, StoreMedia, StoreShot};
use crate::types::{release_year, MatchedBy, MetadataApplyArgs, MetadataCandidate};
use crate::util::{blank_metadata, clip, normalize_title, unique_names, unique_names12};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnId {
    Steam(u32),
    Gog(u64),
}

impl OwnId {
    pub(super) fn from_key(key: &str) -> Option<Self> {
        let (store, uid) = key.split_once('-')?;
        Self::from_parts(store, uid)
    }

    fn from_parts(store: &str, uid: &str) -> Option<Self> {
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        match store {
            "steam" => uid.parse::<u32>().ok().filter(|id| *id > 0).map(Self::Steam),
            "gog" => uid.parse::<u64>().ok().filter(|id| *id > 0).map(Self::Gog),
            _ => None,
        }
    }

    /// A link to a Steam page for another game (a mod, for example) is not
    /// its own store identity. Never use a title search or a joined copy here.
    pub(super) fn own(args: &MetadataApplyArgs, overlay: Option<&LocalGameMeta>) -> Option<Self> {
        if overlay.is_some_and(|m| m.source == "emulator" || m.launch_kind == "emulator") {
            return None;
        }
        let steam = overlay.is_some_and(|m| m.source == "steam" || m.launch_kind == "steam-uri")
            || (overlay.is_none() && (args.runner == "steam" || (args.runner == "sideload" && args.app_name.starts_with("steam_"))));
        if steam {
            return overlay
                .and_then(|m| m.steam_app_id.as_deref())
                .or_else(|| args.app_name.strip_prefix("steam_"))
                .or_else(|| (args.runner == "steam").then_some(args.app_name.as_str()))
                .or(args.steam_app_id.as_deref())
                .and_then(|id| Self::from_parts("steam", id));
        }
        if args.runner == "gog" || overlay.is_some_and(|m| m.source == "gog") {
            return overlay
                .and_then(|m| m.store_game_id.as_deref())
                .or_else(|| (args.runner == "gog").then_some(args.app_name.as_str()))
                .and_then(|id| Self::from_parts("gog", id));
        }
        None
    }

    /// Only a library-owned store identity can certify an existing match. A
    /// Steam page linked in metadata alone is not the game's identity.
    pub(crate) fn for_backfill(md: &CollectionGameMetadata, overlay: Option<&LocalGameMeta>) -> Option<Self> {
        if overlay.is_some_and(|m| m.app_name != md.app_name || m.runner != md.runner) {
            return None;
        }
        let args = MetadataApplyArgs { app_name: md.app_name.clone(), runner: md.runner.clone(), ..Default::default() };
        let own = Self::own(&args, overlay)?;
        let store = match own {
            Self::Steam(_) => "steam",
            Self::Gog(_) => "gog",
        };
        if matches!(md.runner.as_str(), "steam" | "gog") && md.runner != store {
            return None;
        }
        let runner_id = (md.runner == store).then_some(md.app_name.as_str());
        let native_app = match own {
            Self::Steam(_) => md.app_name.strip_prefix("steam_").or(runner_id),
            Self::Gog(_) => runner_id,
        };
        let saved_steam = (store == "steam").then_some(md.steam_app_id.as_deref()).flatten();
        let store_game_id = overlay.filter(|m| m.source == store).and_then(|m| m.store_game_id.as_deref());
        [native_app, saved_steam, store_game_id].into_iter().flatten().all(|id| Self::from_parts(store, id) == Some(own)).then_some(own)
    }

    pub(super) fn cache_key(self) -> String {
        match self {
            Self::Steam(id) => format!("steam-{id}"),
            Self::Gog(id) => format!("gog-{id}"),
        }
    }

    pub(super) fn matched_by(self) -> MatchedBy {
        match self {
            Self::Steam(_) => MatchedBy::SteamId,
            Self::Gog(_) => MatchedBy::Game,
        }
    }

    fn source_and_id(self) -> (u32, u64) {
        match self {
            Self::Steam(id) => (1, u64::from(id)),
            Self::Gog(id) => (5, id),
        }
    }

    pub(super) fn matches(self, game: &Game) -> bool {
        let (source, id) = self.source_and_id();
        game.external_games.iter().any(|e| e.source() == Some(source) && e.numeric_uid() == Some(id))
    }

    /// An explicitly different ID from the same store is not a title match.
    pub(super) fn contradicts(self, game: &Game) -> bool {
        let (source, _) = self.source_and_id();
        !self.matches(game) && game.external_games.iter().any(|e| e.source() == Some(source) && e.numeric_uid().is_some())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum ExternalSource {
    Id(u32),
    Object { id: u32 },
}

#[derive(Clone, Deserialize, Serialize)]
struct ExternalGame {
    uid: Option<String>,
    external_game_source: Option<ExternalSource>,
}

impl ExternalGame {
    fn source(&self) -> Option<u32> {
        self.external_game_source.as_ref().map(|s| match s {
            ExternalSource::Id(id) | ExternalSource::Object { id } => *id,
        })
    }

    fn numeric_uid(&self) -> Option<u64> {
        let uid = self.uid.as_deref()?;
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        uid.parse().ok().filter(|id| *id > 0)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Named {
    id: Option<u64>,
    name: Option<String>,
}

type Names = Vec<Named>;
pub(super) type Platforms = BTreeMap<u32, Named>;

#[derive(Clone, Deserialize, Serialize)]
struct Company {
    company: Option<Named>,
    #[serde(default)]
    developer: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct RatingCategory {
    rating: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Rating {
    organization: Option<Named>,
    rating_category: Option<RatingCategory>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Release {
    platform: Option<u32>,
    date: Option<i64>,
    y: Option<i32>,
}

/// A platform release in LaunchBox's year. A full day can distinguish two
/// such releases if the other one's regional dates rule that day out.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum DateEvidence {
    Unknown,
    OtherYear,
    YearOnly,
    SameDay,
    OtherDay,
}

#[derive(Clone, Deserialize, Serialize)]
struct Image {
    url: Option<String>,
    image_id: Option<String>,
}

impl Image {
    fn image_id(&self) -> Option<&str> {
        // GameDB publishes URLs rather than the IGDB ID. Never forward an
        // arbitrary remote URL: construct only the ordinary IGDB CDN path.
        if let Some(id) = self.image_id.as_deref().filter(|id| valid_image_id(id)) {
            return Some(id);
        }
        image_id_from_url(self.url.as_deref()?)
    }

    fn url(&self, size: &str) -> Option<String> {
        igdb_image_url(self.image_id(), size)
    }
}

fn valid_image_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(crate) fn image_id_from_url(url: &str) -> Option<&str> {
    let path = url
        .strip_prefix("//images.igdb.com/igdb/image/upload/")
        .or_else(|| url.strip_prefix("https://images.igdb.com/igdb/image/upload/"))?;
    let (size, file) = path.split_once('/')?;
    if !size.starts_with("t_") || !valid_image_id(size) {
        return None;
    }
    file.strip_suffix(".jpg").filter(|id| valid_image_id(id))
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Game {
    pub(super) id: u64,
    pub(super) name: String,
    slug: Option<String>,
    url: Option<String>,
    summary: Option<String>,
    storyline: Option<String>,
    aggregated_rating: Option<f64>,
    cover: Option<Image>,
    #[serde(default)]
    screenshots: Vec<Image>,
    #[serde(default)]
    artworks: Vec<Image>,
    #[serde(default)]
    external_games: Vec<ExternalGame>,
    collection: Option<Named>,
    #[serde(default)]
    collections: Names,
    franchise: Option<Named>,
    #[serde(default)]
    franchises: Names,
    #[serde(default)]
    genres: Names,
    #[serde(default)]
    themes: Names,
    #[serde(default)]
    game_modes: Names,
    #[serde(default)]
    involved_companies: Vec<Company>,
    #[serde(default)]
    pub(super) platforms: Vec<u32>,
    #[serde(default)]
    age_ratings: Vec<Rating>,
    first_release_date: Option<i64>,
    #[serde(default)]
    release_dates: Vec<Release>,
}

fn labels<'a>(names: impl Iterator<Item = &'a Named>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .filter_map(|n| n.name.as_deref().map(str::trim))
        .filter(|name| {
            // Preserve '+' when deduplicating competing names (a collection
            // and its '+' edition can be different, just like game titles).
            let parts: Vec<_> = name.split(['+', '＋']).map(normalize_title).collect();
            parts.iter().any(|part| !part.is_empty()) && seen.insert(parts)
        })
        .map(str::to_owned)
        .collect()
}

fn known_year(year: i32) -> bool {
    (1900..=2999).contains(&year)
}

fn utc_date(timestamp: i64) -> Option<NaiveDate> {
    let date = chrono::DateTime::from_timestamp(timestamp, 0)?.date_naive();
    (timestamp != 0 && known_year(date.year())).then_some(date)
}

impl Game {
    pub(super) fn artwork_urls(&self) -> (Option<String>, Option<String>) {
        // Only the original has the source's actual detail: IGDB's 1080p
        // variant can upscale even a 128px original. Downloads are bounded
        // separately; search and gallery thumbnails retain their small variants.
        let cover = self.cover.as_ref().and_then(|i| i.url("original"));
        let hero = self.artworks.iter().find_map(|i| i.url("original")).or_else(|| self.screenshots.iter().find_map(|i| i.url("original")));
        (cover, hero)
    }

    pub(super) fn is_pc(&self) -> bool {
        // IGDB's Windows, Linux, Mac and DOS platform IDs. A PC store entry
        // is also useful evidence for sparse records without platform data.
        self.platforms.iter().any(|id| matches!(id, 3 | 6 | 13 | 14))
            || self.external_games.iter().any(|e| matches!(e.source(), Some(1 | 5 | 26)))
    }

    pub(super) fn original_release(&self) -> Option<String> {
        // Like IGDB's first_release_date, this is the earliest release across
        // platforms, not the date of a later PC store port. GameDB omits the
        // original date_format and status fields: preserve its timestamps as
        // published, even on period boundaries, without guessing precision or
        // distinguishing early access from full releases. A year-only row
        // stays year-only (no invented month/day).
        let exact = |date: NaiveDate| ((date.year(), date.month(), date.day()), date.format("%Y-%m-%d").to_string());
        self.release_dates
            .iter()
            .filter_map(|r| {
                let year = r.y.filter(|y| known_year(*y));
                if let Some(date) = r.date.and_then(utc_date).filter(|d| year.is_none_or(|y| y == d.year())) {
                    return Some(exact(date));
                }
                year.map(|y| ((y, 0, 0), y.to_string()))
            })
            .chain(self.first_release_date.and_then(utc_date).map(exact))
            .min_by_key(|(sort, _)| *sort)
            .map(|(_, display)| display)
    }

    pub(super) fn year(&self) -> Option<i32> {
        release_year(self.original_release().as_deref())
    }

    /// Match a regional release year on this platform. Old typed detail caches
    /// dropped the platform on each release row. Such a date is usable only
    /// when this record lists a single platform.
    pub(super) fn release_evidence(&self, platform: u32, year: i32, day: Option<NaiveDate>) -> DateEvidence {
        use DateEvidence::*;
        let single = self.platforms.as_slice() == [platform];
        let dates =
            self.release_dates.iter().filter(|r| r.platform == Some(platform) || (single && r.platform.is_none())).filter_map(|r| {
                let y = r.y.filter(|y| known_year(*y));
                match r.date.and_then(utc_date) {
                    Some(d) => y.is_none_or(|y| y == d.year()).then_some((d.year(), Some(d))),
                    None => Some((y?, None)),
                }
            });
        // The global first release of a multi-platform record cannot vouch
        // for the release on the local console.
        let first =
            self.first_release_date.and_then(utc_date).filter(|_| single && self.release_dates.is_empty()).map(|d| (d.year(), Some(d)));
        let mut result = Unknown;
        for (y, date) in dates.chain(first) {
            if y != year {
                if result == Unknown {
                    result = OtherYear;
                }
            } else if let Some((actual, expected)) = date.zip(day) {
                if actual == expected {
                    return SameDay;
                }
                if result != YearOnly {
                    result = OtherDay;
                }
            } else {
                result = YearOnly;
            }
        }
        result
    }

    pub(super) fn needs_release_platforms(&self, platform: u32) -> bool {
        self.platforms.len() > 1 && self.platforms.contains(&platform) && self.release_dates.iter().any(|r| r.platform.is_none())
    }

    /// GameDB publishes no game type or version-parent column. A slug can
    /// explicitly distinguish a same-name port/remake from the original.
    pub(super) fn different_edition(&self) -> bool {
        let title = normalize_title(&self.name);
        let slug = normalize_title(self.slug.as_deref().unwrap_or_default());
        slug.split_whitespace().any(|word| {
            matches!(word, "port" | "remake" | "remaster" | "remastered" | "demake") && !title.split_whitespace().any(|w| w == word)
        })
    }

    pub(super) fn ratings(&self) -> Vec<AgeRating> {
        let rows: Vec<_> = self
            .age_ratings
            .iter()
            .filter_map(|r| {
                let system = RatingSystem::from_igdb(r.organization.as_ref()?.name.as_deref()?)?;
                AgeRating::new(system, r.rating_category.as_ref()?.rating.as_deref()?, Vec::new())
            })
            .collect();
        age_rating::merge([rows.as_slice()])
    }

    pub(super) fn adult(&self) -> bool {
        // The Erotic theme is published; individual images have no adult
        // flag. Like the official provider, unlabelled art is not certified.
        self.themes.iter().any(|t| t.id == Some(42) || t.name.as_deref().is_some_and(|n| n.trim().eq_ignore_ascii_case("Erotic")))
    }

    fn page(&self) -> String {
        let valid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        self.slug
            .as_deref()
            .filter(|s| valid(s))
            .or_else(|| self.url.as_deref()?.strip_prefix("https://www.igdb.com/games/").filter(|s| valid(s)))
            .map_or_else(String::new, |slug| format!("https://www.igdb.com/games/{slug}"))
    }

    /// Automatic writes require collection evidence. A lone franchise is
    /// still offered to the user in the ordinary source review.
    pub(super) fn confirmed_series(&self) -> Option<String> {
        let (series, _, review) = self.series();
        series.filter(|_| !review)
    }

    pub(super) fn series(&self) -> (Option<String>, Vec<String>, bool) {
        let collections = labels(self.collections.iter().chain(self.collection.iter()));
        if let [only] = collections.as_slice() {
            return (Some(only.clone()), collections, false);
        }
        let franchises = labels(self.franchises.iter().chain(self.franchise.iter()));
        if collections.is_empty() {
            let series = (franchises.len() == 1).then(|| franchises[0].clone());
            let review = !franchises.is_empty();
            return (series, franchises, review);
        }
        // Collections carry no parent IDs. Only select a parent when the
        // sole franchise is itself a collection and every other collection
        // is a numbered installment of that same series. A shared prefix
        // alone would collapse "Mario Kart" into "Mario". A single Roman
        // letter can also be a brand, as in "Mega Man X".
        if let [franchise] = franchises.as_slice() {
            let parent = normalize_title(franchise);
            let nested = |label: &str| {
                let key = normalize_title(label);
                if !super::compatible_plus(franchise, label) {
                    return false;
                }
                key == parent
                    || key.rsplit_once(' ').is_some_and(|(base, suffix)| {
                        base == parent
                            && (suffix.len() > 1 && super::roman_number(suffix).is_some()
                                || suffix.parse::<usize>().is_ok_and(|n| (1..=super::ROMAN.len()).contains(&n) && n.to_string() == suffix))
                    })
            };
            if collections.iter().all(|label| nested(label)) {
                if let Some(label) = collections.iter().find(|label| normalize_title(label) == parent) {
                    return (Some(label.clone()), collections, false);
                }
            }
        }
        (None, collections, true)
    }

    fn metadata(&self, app_name: &str, runner: &str, platforms: &Platforms) -> CollectionGameMetadata {
        let names = |list: &[Named]| unique_names12(list.iter().map(|n| n.name.as_deref()));
        let mut md = blank_metadata(app_name, runner);
        md.title = Some(self.name.clone());
        let page = self.page();
        if !page.is_empty() {
            md.websites.push(page);
        }
        md.description = clip(self.summary.as_deref().filter(|s| !s.trim().is_empty()).or(self.storyline.as_deref()));
        md.release_date = self.original_release();
        // GameDB only publishes the developer role; not every company that
        // isn't a developer is a publisher. Do not invent publishers.
        md.developers = unique_names12(
            self.involved_companies.iter().filter(|c| c.developer).map(|c| c.company.as_ref().and_then(|n| n.name.as_deref())),
        );
        md.genres = names(&self.genres);
        md.themes = names(&self.themes);
        md.game_modes = names(&self.game_modes);
        md.platforms = unique_names(self.platforms.iter().map(|id| platforms.get(id).and_then(|p| p.name.as_deref())), 10);
        md.critic_score = self.aggregated_rating.filter(|v| v.is_finite() && (0.0..=100.0).contains(v)).map(|v| JsNum(v.round()));
        md.age_ratings = self.ratings();
        (md.cover_url, md.hero_url) = self.artwork_urls();
        // Keep GameDB's ID solely in sourceMatches, never in the official
        // IGDB/Steam identity fields (especially when matched by title).
        md
    }

    pub(super) fn candidate(&self, app: &str, runner: &str, how: MatchedBy, platforms: &Platforms) -> MetadataCandidate {
        let mut candidate = MetadataCandidate::new(ID, self.metadata(app, runner, platforms), Some(how)).with_id(Some(self.id.to_string()));
        candidate.match_name = Some(self.name.clone());
        let (series, options, review) = self.series();
        candidate.metadata.series = series;
        candidate.series_options = options;
        candidate.series_needs_review = review;
        if self.adult() {
            candidate.adult_pictures = ["cover", "hero"].into_iter().map(str::to_owned).collect();
        }
        candidate
    }

    pub(super) fn media(&self, allow_adult: bool) -> StoreMedia {
        let mut seen = HashSet::new();
        let screenshots = if allow_adult || !self.adult() {
            self.screenshots
                .iter()
                .filter_map(|image| {
                    let id = image.image_id()?;
                    seen.insert(id).then(|| StoreShot {
                        thumb: igdb_image_url(Some(id), "screenshot_med").unwrap_or_default(),
                        full: igdb_image_url(Some(id), "1080p").unwrap_or_default(),
                    })
                })
                .take(MAX_SHOTS)
                .collect()
        } else {
            Vec::new()
        };
        // GameDB's videos are YouTube links, not playable HLS manifests.
        StoreMedia { source: ID.into(), page: self.page(), screenshots, released: self.year(), ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn timestamp(year: i32, month: u32, day: u32) -> i64 {
        NaiveDate::from_ymd_opt(year, month, day).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp()
    }

    fn parse(releases: Value) -> Game {
        // Use the public GameDB shape: release rows carry a platform, UTC
        // timestamp and year, but no explicit precision or release status.
        serde_json::from_value(json!({
            "id": 1,
            "name": "Example game",
            "platforms": [48, 6],
            "external_games": [{"uid": "123", "platform": 6, "external_game_source": {"id": 1, "name": "Steam"}}],
            "release_dates": releases
        }))
        .unwrap()
    }

    #[test]
    fn original_release_is_not_the_later_pc_port_date() {
        let game = parse(json!([
            {"date": timestamp(2022, 1, 14), "platform": 6, "y": 2022},
            {"date": timestamp(2018, 4, 20), "platform": 48, "y": 2018},
            {"date": timestamp(2029, 12, 31), "platform": 167, "y": 2029}
        ]));
        assert!(OwnId::Steam(123).matches(&game));
        assert_eq!(game.original_release().as_deref(), Some("2018-04-20"));
        assert_eq!(game.year(), Some(2018));
        let candidate = game.candidate("123", "steam", MatchedBy::SteamId, &Platforms::new());
        assert_eq!(candidate.metadata.release_date.as_deref(), Some("2018-04-20"));
    }

    #[test]
    fn preserve_boundary_dates_without_guessing_precision() {
        for (year, month, day, expected) in
            [(2016, 12, 31, "2016-12-31"), (2028, 12, 31, "2028-12-31"), (2027, 3, 31, "2027-03-31"), (2027, 2, 28, "2027-02-28")]
        {
            let game = parse(json!([{"date": timestamp(year, month, day), "platform": 6, "y": year}]));
            assert_eq!(game.original_release().as_deref(), Some(expected));
        }
    }

    #[test]
    fn retain_year_only_and_skip_unreported_dates() {
        let sparse = parse(json!([
            {"platform": 6},
            {"date": 0, "platform": 14},
            {"date": i64::MAX, "platform": 48},
            {"y": 2004, "platform": 6},
            {"date": timestamp(2010, 1, 20), "platform": 6, "y": 2010}
        ]));
        assert_eq!(sparse.original_release().as_deref(), Some("2004"));
        assert_eq!(sparse.year(), Some(2004));
        assert_eq!(parse(json!([{"platform":6},{"date":0},{"date":i64::MAX}])).original_release(), None);
        let mut reported_first = parse(json!([]));
        reported_first.first_release_date = Some(timestamp(2002, 1, 20));
        assert_eq!(reported_first.original_release().as_deref(), Some("2002-01-20"));
    }
}
