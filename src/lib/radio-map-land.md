# Radio map geography

The land geometry comes from [Natural Earth 1:110m Land](https://github.com/nvkelso/natural-earth-vector/blob/master/geojson/ne_110m_land.geojson), which Natural Earth distributes in the [public domain](https://www.naturalearthdata.com/about/terms-of-use/). The source GeoJSON SHA-256 was `9e0729ee253ca7d7a5c4ae9395fb1902264c5377c52e224d13dd85010e2835d9`.

The bundled JSON retains the polygon rings, transforming each longitude and latitude to integer tenths of a degree as `round((longitude + 180) * 10)` and `round((90 - latitude) * 10)`. It drops consecutive duplicate points and rings shorter than four points. The map loads the geometry from its own lazy chunk. Station markers come from coordinates supplied by the station directory.

Coordinate and country search field names follow the [Radio Browser API reference](https://de1.api.radio-browser.info/#Advanced_station_search). The compact land JSON SHA-256 is `823fbb1b36faf515d012903223b28096166e91b3d96a059701d31c905b3466a8`.

## Place names

`radio-map-labels.json` holds `[name, x, y]` in the same tenths of a degree: 176 country label points (with Natural Earth's `LABELRANK`) from [1:110m Admin 0 Countries](https://github.com/nvkelso/natural-earth-vector/blob/master/geojson/ne_110m_admin_0_countries.geojson) (source SHA-256 `6866c877d39cba9c357620878839b336d569f8c662d3cfab4cb1dbe2d39c977f`, Antarctica left out) and 395 cities of at least a million people, largest first, from [1:50m Populated Places](https://github.com/nvkelso/natural-earth-vector/blob/master/geojson/ne_50m_populated_places_simple.geojson) (source SHA-256 `8e70756b39fae9bcdc1e332bfc510c024c5edd3a13203ffd20092ee37b61d978`). Both are public domain. The file is 13 KB (6 KB compressed) and loads with the map.
