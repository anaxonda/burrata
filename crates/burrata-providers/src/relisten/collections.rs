//! Relisten's collections: taper and scene archives that span many artists. Most of their artists are
//! not in the artist directory, but each one opens by its ID like any other.

use super::*;

/// One request lists every recording of a collection; the largest is a few thousand rows.
const MAX_COLLECTION_BODY: usize = 24 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub show_count: u32,
    pub artist_count: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct CollectionShow {
    pub artist: Artist,
    #[serde(flatten)]
    pub show: Show,
}

#[derive(Clone, Debug, Default)]
pub struct CollectionFilter {
    /// Artist or event name, in part.
    pub query: Option<String>,
    /// Venue names; any of them matches.
    pub venues: Vec<String>,
    pub year_from: Option<u16>,
    pub year_to: Option<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionPage {
    pub shows: Vec<CollectionShow>,
    pub total: usize,
    /// Years and venues of the whole collection (or of the named artist), whatever else is chosen.
    pub years: Vec<Year>,
    pub venues: Vec<Venue>,
    pub next_offset: Option<usize>,
}

pub fn valid_collection_id(id: &str) -> bool {
    canonical_id(id, "collection_")
}

impl Relisten {
    pub async fn collections(&self) -> Result<Arc<Vec<Collection>>> {
        self.collections
            .get((), async {
                let rows: Vec<wire::Collection> = self
                    .fetch(self.client.get(format!("{API}/collections")))
                    .await?;
                Ok(rows
                    .into_iter()
                    .filter(|row| valid_collection_id(&row.id))
                    .filter_map(|row| {
                        Some(Collection {
                            name: text(row.name, 120)?,
                            id: row.id,
                            show_count: row.show_count.unwrap_or(0),
                            artist_count: row.artist_count.unwrap_or(0),
                        })
                    })
                    .collect())
            })
            .await
    }

    async fn collection_artists(&self, id: &str) -> Result<Arc<Vec<Artist>>> {
        self.collection_artists
            .get(id.to_owned(), async {
                let rows: Vec<wire::CollectionArtist> = self
                    .fetch(self.client.get(format!("{API}/collections/{id}/artists")))
                    .await?;
                Ok(rows.into_iter().filter_map(collection_artist).collect())
            })
            .await
    }

    /// Artists and events whose name holds `query` and who are only inside a collection. A collection
    /// that cannot be read adds nothing.
    pub(super) async fn collection_only_artists(
        &self,
        query: &str,
        known: &HashSet<&str>,
    ) -> Vec<Artist> {
        let mut found = HashMap::<String, Artist>::new();
        let Ok(collections) = self.collections().await else {
            return Vec::new();
        };
        for collection in collections.iter() {
            let Ok(artists) = self.collection_artists(&collection.id).await else {
                continue;
            };
            for artist in artists.iter() {
                if known.contains(artist.id.as_str()) || !match_key(&artist.name).contains(query) {
                    continue;
                }
                let held = found
                    .entry(artist.id.clone())
                    .or_insert_with(|| artist.clone());
                held.recordings = held.recordings.max(artist.recordings);
            }
        }
        found.into_values().collect()
    }

    async fn collection_rows(&self, id: &str) -> Result<Arc<Vec<CollectionShow>>> {
        if !valid_collection_id(id) {
            return Err(LiveError::Invalid);
        }
        let artists = self.collection_artists(id).await?;
        self.collection_shows
            .get(id.to_owned(), async {
                let rows: Vec<wire::Show> = self
                    .fetch_capped(
                        self.client
                            .get(format!("{API}/collections/{id}/shows"))
                            .timeout(Duration::from_secs(30)),
                        MAX_COLLECTION_BODY,
                    )
                    .await?;
                Ok(joined(rows, &artists))
            })
            .await
    }

    pub async fn list_collection_shows(
        &self,
        id: &str,
        filter: &CollectionFilter,
        offset: usize,
        limit: usize,
    ) -> Result<CollectionPage> {
        let rows = self.collection_rows(id).await?;
        Ok(filtered(&rows, filter, offset, limit))
    }
}

fn collection_artist(row: wire::CollectionArtist) -> Option<Artist> {
    let mut found = artist(wire::Artist {
        id: row.artist_id,
        name: row.name,
        slug: row.slug,
        musicbrainz_id: None,
    })?;
    found.recordings = Some(row.show_count.unwrap_or(0));
    Some(found)
}

/// Newest first, each recording under its own artist.
fn joined(rows: Vec<wire::Show>, artists: &[Artist]) -> Vec<CollectionShow> {
    let artists: HashMap<&str, &Artist> =
        artists.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut seen = HashSet::new();
    let mut shows: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            let artist = *artists.get(row.artist_id.as_str())?;
            let show = show(row, artist)?;
            seen.insert(show.id.clone()).then(|| CollectionShow {
                artist: artist.clone(),
                show,
            })
        })
        .collect();
    shows.sort_unstable_by(|a, b| (b.show.date, &b.show.id).cmp(&(a.show.date, &a.show.id)));
    shows
}

fn filtered(
    rows: &[CollectionShow],
    filter: &CollectionFilter,
    offset: usize,
    limit: usize,
) -> CollectionPage {
    let query = filter.query.as_deref().map(match_key).unwrap_or_default();
    // A page keeps several names as one comma-separated value, so commas do not tell halls apart.
    let hall = |name: &str| match_key(&name.replace(',', " "));
    let chosen: HashSet<String> = filter.venues.iter().map(|name| hall(name)).collect();
    let named: Vec<_> = rows
        .iter()
        .filter(|row| query.is_empty() || match_key(&row.artist.name).contains(&query))
        .collect();
    let mut years = HashMap::<u16, u32>::new();
    let mut venues = HashMap::<String, Venue>::new();
    for row in &named {
        if let Ok(year) = u16::try_from(row.show.date.year()) {
            *years.entry(year).or_default() += 1;
        }
        // A hall's number counts recordings of the chosen years.
        let year = row.show.date.year();
        let in_years = filter.year_from.is_none_or(|from| year >= i32::from(from))
            && filter.year_to.is_none_or(|to| year <= i32::from(to));
        // Each artist has its own ID for a hall, so halls are told apart by name.
        if let Some(venue) = row.show.venue.as_ref().filter(|_| in_years) {
            let held = venues
                .entry(match_key(&venue.name))
                .or_insert_with(|| Venue {
                    id: None,
                    name: venue.name.clone(),
                    location: venue.location.clone(),
                    show_count: Some(0),
                });
            held.show_count = held.show_count.map(|count| count.saturating_add(1));
        }
    }
    let mut years: Vec<_> = years
        .into_iter()
        .map(|(year, show_count)| Year { year, show_count })
        .collect();
    years.sort_unstable_by_key(|row| std::cmp::Reverse(row.year));
    let mut venues: Vec<_> = venues.into_values().collect();
    venues.sort_by_cached_key(|row| match_key(&row.name));
    let matching: Vec<_> = named
        .into_iter()
        .filter(|row| {
            let year = row.show.date.year();
            filter.year_from.is_none_or(|from| year >= i32::from(from))
                && filter.year_to.is_none_or(|to| year <= i32::from(to))
                && (chosen.is_empty()
                    || row
                        .show
                        .venue
                        .as_ref()
                        .is_some_and(|venue| chosen.contains(&hall(&venue.name))))
        })
        .collect();
    let total = matching.len();
    let (shows, next_offset) = page(matching.into_iter(), offset, limit);
    CollectionPage {
        shows,
        total,
        years,
        venues,
        next_offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(prefix: &str, last: char) -> String {
        format!("{prefix}0000000000000000000000000{last}")
    }

    fn only_artist(name: &str, last: char) -> Artist {
        collection_artist(wire::CollectionArtist {
            artist_id: id("artist_", last),
            name: Some(name.into()),
            slug: Some(format!("scene-{last}")),
            show_count: Some(2),
        })
        .unwrap()
    }

    fn row(artist: char, show: char, date: &str, venue: &str) -> wire::Show {
        serde_json::from_value(serde_json::json!({
            "id": id("show_", show), "artist_id": id("artist_", artist), "display_date": date,
            "imported_venue": {"artist_id": id("artist_", artist), "id": format!("imported_venue_{show}"), "name": venue},
        }))
        .unwrap()
    }

    #[test]
    fn a_collection_joins_its_artists_and_filters_by_name_venue_and_years() {
        let artists = [
            only_artist("North Crew", '1'),
            only_artist("South Crew", '2'),
        ];
        let rows = joined(
            vec![
                row('1', 'a', "1991-03-01", "Example Hall"),
                row('2', 'b', "1994-07-02", "example hall"),
                row('2', 'c', "1996-01-05", "Other Room"),
                // No artist in the collection: left out.
                row('3', 'd', "1997-01-05", "Other Room"),
            ],
            &artists,
        );
        let all = filtered(&rows, &CollectionFilter::default(), 0, 2);
        assert_eq!((all.total, all.next_offset), (3, Some(2)));
        assert_eq!(all.shows[0].artist.name, "South Crew");
        assert_eq!(all.venues.len(), 2);
        assert_eq!(all.venues[0].show_count, Some(2));
        let some = filtered(
            &rows,
            &CollectionFilter {
                query: Some("south".into()),
                venues: vec!["Example Hall".into()],
                year_from: Some(1992),
                year_to: None,
            },
            0,
            10,
        );
        assert_eq!(some.total, 1);
        assert_eq!(some.shows[0].show.date.to_string(), "1994-07-02");
        assert_eq!(some.years.len(), 2);
        assert!(some.venues.iter().all(|venue| venue.show_count == Some(1)));
    }
}
