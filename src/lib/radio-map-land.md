# Radio map geography

The land geometry comes from [Natural Earth 1:110m Land](https://github.com/nvkelso/natural-earth-vector/blob/master/geojson/ne_110m_land.geojson), which Natural Earth distributes in the [public domain](https://www.naturalearthdata.com/about/terms-of-use/). The source GeoJSON SHA-256 was `9e0729ee253ca7d7a5c4ae9395fb1902264c5377c52e224d13dd85010e2835d9`.

The bundled JSON retains the polygon rings, transforming each longitude and latitude to integer tenths of a degree as `round((longitude + 180) * 10)` and `round((90 - latitude) * 10)`. It drops consecutive duplicate points and rings shorter than four points. The map loads the geometry from its own lazy chunk. Station markers come from coordinates supplied by the station directory.

Coordinate and country search field names follow the [Radio Browser API reference](https://de1.api.radio-browser.info/#Advanced_station_search). The compact land JSON SHA-256 is `823fbb1b36faf515d012903223b28096166e91b3d96a059701d31c905b3466a8`.
