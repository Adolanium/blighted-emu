// SPDX-License-Identifier: AGPL-3.0-or-later
//! The in-game store: the client reads the offers with one web request
//! (`docs/re/2026-11-02-shop-services.md`), and buys one over the game connection (898). The
//! server answers with 5936 and 1285, and the own entitlements change (89 retail purchases, 14
//! read: 215 ms, 396 ms and 422 ms, `HiveChangeSkins` 1781418768300 ms).

use nw_messages::RAW_ID_LEN;
use nw_messages::store::StorePurchase;
use nw_protocol::store_api::STORE_CURRENCY;
use reqwest::Client;
use serde::Deserialize;

use crate::holdings::Holdings;

/// The language of the retail purchases read.
const LANGUAGE: &str = "en-US";
/// The word and the two bytes with no known meaning of the retail purchases read.
const PURCHASE_WORD: u32 = 1;
const PURCHASE_BYTE_B: u8 = 0;
const PURCHASE_BYTE_C: u8 = 1;
/// The most purchases of an offer with no limit.
const UNLIMITED: u32 = 0;
/// The kind of an entitlement that is spent, and can be bought again.
const CONSUMABLE: &str = "Consumable";

/// The answer to the catalog request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    currency_code: String,
    country_code: String,
    offers: Vec<Offer>,
}

/// One offer of the store.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    offer_id: String,
    acquisition_count: u32,
    /// How often an account can buy it; 0: as often as it likes (retail: the token of the barber
    /// has 0 and was bought 20 times).
    max_acquisition_count: u32,
    entitlements: Vec<Given>,
    in_game_currency_prices: Vec<Price>,
}

/// What an offer gives.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Given {
    alias: String,
    #[serde(rename = "type")]
    kind: String,
}

/// What an offer costs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Price {
    sales_price_with_discount: u32,
    currency_entitlement_alias: String,
}

impl Offer {
    /// Its price in the store currency.
    fn price(&self) -> Option<u32> {
        self.in_game_currency_prices
            .iter()
            .find(|price| price.currency_entitlement_alias == STORE_CURRENCY)
            .map(|price| price.sales_price_with_discount)
    }

    /// The token it gives, when it gives one that is spent.
    fn token(&self) -> Option<&str> {
        match self.entitlements.as_slice() {
            [given] if given.kind == CONSUMABLE => Some(&given.alias),
            _ => None,
        }
    }

    /// Whether the account can buy it once more.
    const fn is_open(&self) -> bool {
        self.max_acquisition_count == UNLIMITED
            || self.acquisition_count < self.max_acquisition_count
    }
}

impl Catalog {
    /// Reads the offers of the service at `game_url` for the player `persona` as the client does.
    ///
    /// # Errors
    ///
    /// Returns the error of the request, or of an answer that is no catalog.
    pub async fn load(
        http: &Client,
        game_url: &str,
        persona: &str,
    ) -> Result<Self, reqwest::Error> {
        let url = format!(
            "{game_url}/players/{persona}/games/new-world/platforms/steam/catalog?type=MTX"
        );
        let reply = http.get(url).send().await?.error_for_status()?;
        reply.json().await
    }

    /// The purchase `request` of the cheapest token the account of `held` can pay, and that token.
    ///
    /// # Errors
    ///
    /// Says why there is none.
    pub fn token_purchase(
        &self,
        held: &Holdings,
        request: [u8; RAW_ID_LEN],
    ) -> Result<(StorePurchase, String), String> {
        let (price, offer, token) = self
            .offers
            .iter()
            .filter(|offer| offer.is_open())
            .filter_map(|offer| Some((offer.price()?, offer, offer.token()?)))
            .min_by_key(|(price, ..)| *price)
            .ok_or("the store sells no token")?;
        let marks = held.entitlement(STORE_CURRENCY);
        if marks < price {
            return Err(format!(
                "the cheapest token costs {price} {STORE_CURRENCY}, the account has {marks}"
            ));
        }
        let purchase = StorePurchase {
            language: LANGUAGE.into(),
            currency: self.currency_code.clone().into(),
            country: self.country_code.clone().into(),
            word_a: PURCHASE_WORD,
            transaction: request,
            offer: offer.offer_id.clone().into(),
            offer_again: offer.offer_id.clone().into(),
            byte_b: PURCHASE_BYTE_B,
            product: STORE_CURRENCY.into(),
            price,
            byte_c: PURCHASE_BYTE_C,
        };
        Ok((purchase, token.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];

    /// A mount and a token for 0 that the account cannot buy again, and two tokens at `prices`; the shape of the retail
    /// answer in `docs/re/2026-11-02-shop-services.md`.
    fn catalog(prices: [u32; 2]) -> Catalog {
        let offer = |id: &str, kind: &str, price: u32, got: u32, most: u32| {
            serde_json::json!({
                "offerId": id, "acquisitionCount": got, "maxAcquisitionCount": most,
                "entitlements": [{ "alias": id, "type": kind, "amount": 1 }],
                "inGameCurrencyPrices": [{
                    "salesPriceWithDiscount": price, "currencyEntitlementAlias": STORE_CURRENCY
                }]
            })
        };
        let [first, second] = prices;
        serde_json::from_value(serde_json::json!({
            "currencyCode": "USD", "countryCode": "US", "etag": "x",
            "offers": [
                offer("Mount", "Durable", 0, 1, 1),
                offer("Token_Spent", CONSUMABLE, 0, 1, 1),
                offer("Token_A", CONSUMABLE, first, 20, UNLIMITED),
                offer("Token_B", CONSUMABLE, second, 0, UNLIMITED),
            ]
        }))
        .expect("a catalog")
    }

    #[test]
    fn the_cheapest_token_is_bought_as_a_retail_client_buys() {
        let (purchase, token) = catalog([5, 0])
            .token_purchase(&Holdings::default(), REQUEST)
            .expect("a free token");
        assert_eq!(token, "Token_B");
        assert_eq!(purchase.offer, purchase.offer_again);
        assert_eq!((purchase.price, purchase.transaction), (0, REQUEST));
        assert_eq!(purchase.product, STORE_CURRENCY.as_bytes());
    }

    #[test]
    fn a_token_the_account_cannot_pay_is_not_bought() {
        let refused = catalog([5, 9]).token_purchase(&Holdings::default(), REQUEST);
        assert!(refused.is_err());
        assert!(
            Catalog::default()
                .token_purchase(&Holdings::default(), REQUEST)
                .is_err()
        );
    }
}
