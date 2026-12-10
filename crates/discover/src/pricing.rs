//! Purchasing region and display currency are independent. Reference FX never
//! changes the actual store offer or checkout link.
use super::{alternative, http_agent, Game, Price};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum Region {
    #[default]
    Australia,
    UnitedStates,
}
impl Region {
    pub const ALL: [Self; 2] = [Self::Australia, Self::UnitedStates];
    pub fn country(self) -> &'static str {
        match self {
            Self::Australia => "AU",
            Self::UnitedStates => "US",
        }
    }
    pub fn currency(self) -> &'static str {
        match self {
            Self::Australia => "AUD",
            Self::UnitedStates => "USD",
        }
    }
    pub fn locale(self) -> &'static str {
        match self {
            Self::Australia => "en-AU",
            Self::UnitedStates => "en-US",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum Currency {
    #[default]
    USD,
    AUD,
    EUR,
    GBP,
    CAD,
}
impl Currency {
    pub const ALL: [Self; 5] = [Self::USD, Self::AUD, Self::EUR, Self::GBP, Self::CAD];
    pub fn code(self) -> &'static str {
        match self {
            Self::USD => "USD",
            Self::AUD => "AUD",
            Self::EUR => "EUR",
            Self::GBP => "GBP",
            Self::CAD => "CAD",
        }
    }
}

pub fn money(code: &str, cents: u64) -> String {
    format!("{code} {}.{:02}", cents / 100, cents % 100)
}

/// ECB euro reference rate observations, scaled to 10^6. No floating point
/// or invented fallback. Display only; not a foreign exchange quotation.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FxRates {
    pub date: String,
    rates: BTreeMap<String, u64>,
}
impl FxRates {
    pub fn fresh(&self, now: u64) -> bool {
        let Some(today) = chrono::DateTime::from_timestamp(now as i64, 0).map(|d| d.date_naive()) else { return false };
        chrono::NaiveDate::parse_from_str(&self.date, "%Y-%m-%d")
            .is_ok_and(|d| (0..=4).contains(&today.signed_duration_since(d).num_days()))
    }
    pub fn convert(&self, amount: u64, from: &str, to: Currency, now: u64) -> Option<u64> {
        if !self.fresh(now) {
            return None;
        }
        let from = u128::from(*self.rates.get(from)?);
        let to = u128::from(*self.rates.get(to.code())?);
        if from == 0 || to == 0 {
            return None;
        }
        u64::try_from((u128::from(amount) * to + from / 2) / from).ok()
    }
    pub fn fetch(now: u64) -> Result<Self, String> {
        let mut response =
            http_agent(12).get("https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml").call().map_err(|e| e.to_string())?;
        let raw = response.body_mut().with_config().limit(32 * 1024).read_to_string().map_err(|e| e.to_string())?;
        parse_rates(&raw, now).ok_or_else(|| "Invalid or stale ECB reference rates".into())
    }
}

/// Accept only the exact public daily document's Cube attributes. No XML
/// entity resolution, external references or arbitrary URL handling.
pub fn parse_rates(raw: &str, now: u64) -> Option<FxRates> {
    if raw.len() > 32 * 1024 || raw.contains("<!") || !raw.contains("http://www.ecb.int/vocabulary/2002-08-01/eurofxref") {
        return None;
    }
    let mut dates = raw.match_indices("<Cube time='");
    let (i, key) = dates.next()?;
    if dates.next().is_some() {
        return None;
    }
    let date = raw[i + key.len()..].split_once("'")?.0.to_owned();
    let mut rates = BTreeMap::from([("EUR".into(), 1_000_000)]);
    for row in raw.split("<Cube currency='").skip(1) {
        let (code, rest) = row.split_once("' rate='")?;
        let value = rest.split_once("'/>")?.0;
        if !Currency::ALL.iter().any(|c| c.code() == code) {
            continue;
        }
        let (whole, fraction) = value.split_once('.')?;
        if fraction.is_empty() || fraction.len() > 6 || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) {
            return None;
        }
        let scaled = whole
            .parse::<u64>()
            .ok()?
            .checked_mul(1_000_000)?
            .checked_add(fraction.parse::<u64>().ok()? * 10u64.pow(6 - fraction.len() as u32))?;
        if scaled == 0 || scaled > 1_000_000_000 || rates.insert(code.into(), scaled).is_some() {
            return None;
        }
    }
    let result = FxRates { date, rates };
    (Currency::ALL.iter().all(|c| result.rates.contains_key(c.code())) && result.fresh(now)).then_some(result)
}

pub fn displayed(price: &Price, cents: u64, currency: Currency, rates: Option<&FxRates>, now: u64) -> String {
    if price.currency != currency.code() {
        if let Some(converted) = rates.and_then(|r| r.convert(cents, &price.currency, currency, now)) {
            return format!("≈ {}", money(currency.code(), converted));
        }
    }
    money(&price.currency, cents)
}

/// Only curated, independently verified standard base-game counterparts, not
/// a title match, bundle, DLC, subscription or giveaway. Different DRM is
/// kept explicit in the UI. Compare actual native prices before FX rounding.
pub fn savings(a: &Game, b: &Game, region: Region, now: u64) -> Option<u64> {
    if alternative(&a.product).as_ref() != Some(&b.product)
        || a.checked_at.is_none()
        || b.checked_at.is_none()
        || a.dlc_parent.is_some()
        || b.dlc_parent.is_some()
        || a.upcoming
        || b.upcoming
        || a.free_to_play
        || b.free_to_play
    {
        return None;
    }
    let a = a.current_price(now)?;
    let b = b.current_price(now)?;
    if a.currency != region.currency() || b.currency != region.currency() || a.final_price == 0 || b.final_price == 0 {
        return None;
    }
    (a.final_price != b.final_price).then(|| a.final_price.abs_diff(b.final_price))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verified_pair_savings_use_native_prices_only() {
        let now = 100;
        let mut games = super::super::fixtures();
        let mut a = games.remove(games.iter().position(|g| g.product.id == "1903340").unwrap());
        let mut b = games.remove(games.iter().position(|g| g.product.id == "2125022825").unwrap());
        let price = |currency: &str, final_price| Price {
            currency: currency.into(),
            initial: 9999,
            final_price,
            discount_percent: 0,
            checked_at: now,
            expires_at: None,
        };
        a.checked_at = Some(now);
        b.checked_at = Some(now);
        a.price = Some(price("AUD", 7000));
        b.price = Some(price("AUD", 6000));
        assert_eq!(savings(&a, &b, Region::Australia, now), Some(1000));
        assert_eq!(savings(&a, &b, Region::UnitedStates, now), None);
        assert_eq!(savings(&a, &b, Region::Australia, now + 3600), None);
        b.price = Some(price("USD", 5000));
        assert!(savings(&a, &b, Region::Australia, now).is_none());
        b.price = Some(price("AUD", 6000));
        b.product.id = "123".into();
        assert!(savings(&a, &b, Region::Australia, now).is_none());
        assert_eq!(displayed(a.price.as_ref().unwrap(), 7000, Currency::USD, None, now), "AUD 70.00");
    }

    #[test]
    #[ignore = "explicit public ECB reference-rate contract check"]
    fn ecb_live_contract() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let rates = FxRates::fetch(now).unwrap();
        assert!(rates.convert(100, "AUD", Currency::USD, now).is_some());
        eprintln!("ECB reference date {}", rates.date);
    }

    #[test]
    fn fx_rounding_and_staleness() {
        let now = 1796860800; // 2026-12-10 UTC
        let raw = "<root xmlns='http://www.ecb.int/vocabulary/2002-08-01/eurofxref'><Cube time='2026-12-09'><Cube currency='USD' rate='1.10'/><Cube currency='AUD' rate='1.50'/><Cube currency='GBP' rate='0.80'/><Cube currency='CAD' rate='1.40'/></Cube></root>";
        let rates = parse_rates(raw, now).unwrap();
        assert_eq!(rates.convert(1000, "AUD", Currency::USD, now), Some(733));
        assert_eq!(rates.convert(1, "USD", Currency::AUD, now), Some(1));
        assert!(rates.convert(1000, "AUD", Currency::USD, now + 5 * 86400).is_none());
        assert!(parse_rates(&raw.replace("1.50", "0.00"), now).is_none());
        assert!(parse_rates(&raw.replace("2026-12-09", "2027-01-01"), now).is_none());
    }
}
