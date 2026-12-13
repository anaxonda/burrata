use crate::{artists, catalog_artist_crosswalk};
type Links = std::collections::BTreeMap<String, Vec<String>>;
pub async fn identity_links(
    service: &artists::ArtistService,
    artists: Vec<artists::ArtistRef>,
    expand_youtube: Option<bool>,
) -> Result<Links, String> {
    let mut result = std::collections::BTreeMap::new();
    for artist in artists.into_iter().take(4) {
        let links = match service.catalog_artist_identity_links(&artist).await {
            Ok(links) => Ok(links),
            Err(_) => service.catalog_artist_identity_links(&artist).await,
        };
        let Ok(mut links) = links else { continue };
        if expand_youtube.unwrap_or(true) {
            let expanded = catalog_artist_crosswalk::expand_youtube_links(&links).await;
            links.extend(expanded);
        }
        links.sort();
        links.dedup();
        result.insert(format!("artist:musicbrainz:{}", artist.id), links);
    }
    Ok(result)
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogReleaseLinkRequest {
    #[serde(flatten)]
    pub release: artists::ArtistRef,
    pub source_url: String,
}

pub async fn release_links(
    service: &artists::ArtistService,
    releases: Vec<CatalogReleaseLinkRequest>,
) -> Result<Links, String> {
    let mut result = std::collections::BTreeMap::new();
    for request in releases.into_iter().take(4) {
        let links = match service
            .catalog_release_identity_links(&request.release, &request.source_url)
            .await
        {
            Ok(links) => Ok(links),
            Err(_) => {
                service
                    .catalog_release_identity_links(&request.release, &request.source_url)
                    .await
            }
        };
        if let Ok(mut links) = links {
            links.sort();
            links.dedup();
            result.insert(
                format!("{}:{}", request.release.provider, request.release.id),
                links,
            );
        }
    }
    Ok(result)
}
