//! The server's SGDB proxy as an [`SgdbSource`] ([ADR 0046] § The desktop): search and game
//! lookup through `GET /api/v1/sgdb/search?term=` and `GET /api/v1/sgdb/games/{id}`. Images are
//! not served in M6: [`SgdbSource::assets`] and [`SgdbSource::download`] fail with
//! [`SgdbError::Unsupported`], and the caller uses the user's own key for them.
//!
//! The server's answer is untrusted like SGDB's own: names lose control characters and are cut
//! to 256 characters, and a list holds at most 50 games.
//!
//! [ADR 0046]: ../../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md

use protocol::SgdbGame;
use reqwest::Method;
use sgdb::{Asset, AssetKind, DownloadedImage, Game, SgdbError, SgdbFuture, SgdbSource};

use super::Cloud;
use super::http::{HttpError, Request};
use super::sync::ApiError;

/// The most games of a search answer that are kept.
const MAX_RESULTS: usize = 50;

/// The longest name kept, as the `sgdb` crate keeps.
const MAX_NAME_CHARS: usize = 256;

/// The cloud proxy of the account's server. Cheap to clone.
#[derive(Debug, Clone)]
pub struct CloudSgdb {
    cloud: Cloud,
}

impl CloudSgdb {
    pub(crate) fn new(cloud: Cloud) -> Self {
        Self { cloud }
    }

    fn error(&self, error: ApiError) -> SgdbError {
        match error {
            ApiError::Core(error) => {
                tracing::info!(code = %error.code(), "the cloud SGDB proxy is not usable");
                SgdbError::Network
            }
            ApiError::Http(HttpError::Network) => SgdbError::Network,
            ApiError::Http(HttpError::BadResponse) => SgdbError::BadResponse {
                reason: "the cloud proxy's answer",
            },
            ApiError::Http(HttpError::Status {
                status,
                code,
                retry_after,
            }) => match (status, code.as_deref()) {
                (404, Some(protocol::codes::SGDB_DISABLED)) => {
                    self.cloud.sgdb_proxy_gone();
                    SgdbError::Unsupported
                }
                (404, _) => SgdbError::NotFound,
                (429 | 503, _) => SgdbError::RateLimited { retry_after },
                (400 | 422, _) => SgdbError::InvalidInput {
                    reason: "The server refused the search term",
                },
                (status @ 500..=599, _) => SgdbError::Server { status },
                _ => SgdbError::BadResponse {
                    reason: "the cloud proxy refused the request",
                },
            },
        }
    }
}

/// The term as the server takes it: trimmed, 1 to 100 characters, no control characters.
fn check_term(term: &str) -> Result<&str, SgdbError> {
    let term = term.trim();
    if term.is_empty() {
        return Err(SgdbError::InvalidInput {
            reason: "The search term is empty",
        });
    }
    if term.chars().count() > protocol::SGDB_TERM_MAX_CHARS {
        return Err(SgdbError::InvalidInput {
            reason: "The search term is longer than 100 characters",
        });
    }
    if term.chars().any(char::is_control) {
        return Err(SgdbError::InvalidInput {
            reason: "The search term contains control characters",
        });
    }
    Ok(term)
}

/// Unix seconds of 1 January of `year`, 00:00 UTC (the proxy sends only the year).
fn year_start(year: i32) -> i64 {
    // Days from 1970-01-01 to `year`-01-01 (the civil-from-days inverse, for 1 January).
    let y = i64::from(year) - 1;
    let days = 365 * (y - 1969) + (y.div_euclid(4) - 1969_i64.div_euclid(4))
        - (y.div_euclid(100) - 1969_i64.div_euclid(100))
        + (y.div_euclid(400) - 1969_i64.div_euclid(400));
    days * 86_400
}

fn to_game(game: SgdbGame) -> Option<Game> {
    if game.id == 0 || game.id > protocol::MAX_SGDB_ID {
        return None;
    }
    let name: String = game
        .name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let name = name.trim().to_owned();
    if name.is_empty() {
        return None;
    }
    Some(Game {
        id: game.id,
        name,
        verified: game.verified,
        release_date: game
            .release_year
            .filter(|y| (1900..=9999).contains(y))
            .map(year_start),
    })
}

impl SgdbSource for CloudSgdb {
    fn search<'a>(&'a self, term: &'a str) -> SgdbFuture<'a, Vec<Game>> {
        Box::pin(async move {
            let term = check_term(term)?;
            let query = [("term", term)];
            let request = Request {
                method: Method::GET,
                path: "/api/v1/sgdb/search",
                query: &query,
                max_body: Some(256 * 1024),
            };
            let games: Vec<SgdbGame> = self
                .cloud
                .api(&request, None::<&()>)
                .await
                .map_err(|e| self.error(e))?;
            Ok(games
                .into_iter()
                .take(MAX_RESULTS)
                .filter_map(to_game)
                .collect())
        })
    }

    fn game(&self, id: u64) -> SgdbFuture<'_, Game> {
        Box::pin(async move {
            if id == 0 || id > protocol::MAX_SGDB_ID {
                return Err(SgdbError::InvalidInput {
                    reason: "The SteamGridDB ID is not valid",
                });
            }
            let path = format!("/api/v1/sgdb/games/{id}");
            let request = Request {
                method: Method::GET,
                path: &path,
                query: &[],
                max_body: None,
            };
            let game: SgdbGame = self
                .cloud
                .api(&request, None::<&()>)
                .await
                .map_err(|e| self.error(e))?;
            if game.id != id {
                return Err(SgdbError::BadResponse {
                    reason: "the cloud proxy answered for another game",
                });
            }
            to_game(game).ok_or(SgdbError::BadResponse {
                reason: "the cloud proxy's game",
            })
        })
    }

    fn assets(&self, _game_id: u64, _kind: AssetKind) -> SgdbFuture<'_, Vec<Asset>> {
        Box::pin(async { Err(SgdbError::Unsupported) })
    }

    fn download<'a>(&'a self, _asset: &'a Asset) -> SgdbFuture<'a, DownloadedImage> {
        Box::pin(async { Err(SgdbError::Unsupported) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn years_become_the_first_of_january() {
        for year in [1970, 1971, 1999, 2000, 2020, 2024, 2100, 1950] {
            let seconds = year_start(year);
            let date = jiff::tz::TimeZone::UTC
                .to_datetime(jiff::Timestamp::from_second(seconds).expect("in range"));
            assert_eq!(
                (date.year(), date.month(), date.day(), date.hour()),
                (i16::try_from(year).expect("year"), 1, 1, 0),
                "{year}"
            );
        }
    }

    #[test]
    fn names_from_the_server_are_cleaned() {
        let game = to_game(SgdbGame {
            id: 7,
            name: format!("Ha\u{0007}des{}", "x".repeat(300)),
            release_year: Some(2020),
            verified: true,
        })
        .expect("game");
        assert!(game.name.starts_with("Hades"));
        assert_eq!(game.name.chars().count(), MAX_NAME_CHARS);
        assert!(
            to_game(SgdbGame {
                id: 0,
                name: "x".to_owned(),
                release_year: None,
                verified: false,
            })
            .is_none()
        );
        assert!(check_term("  ").is_err());
        assert!(check_term(&"x".repeat(101)).is_err());
        assert_eq!(check_term(" Hades ").expect("term"), "Hades");
    }
}
