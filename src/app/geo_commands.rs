//! Registers the geospatial command families (GEO*): each handler reads its
//! own command text. They are tried before the variables and the system
//! variables; their names overlap no other family.

use super::commands::AppCommandFamily;

inventory::submit!(AppCommandFamily {
    order: 401,
    dispatch: |app, cmd, i| app.dispatch_geo(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 402,
    dispatch: |app, cmd, i| app.dispatch_geomap(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 403,
    dispatch: |app, cmd, i| app.dispatch_geozoom(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 404,
    dispatch: |app, cmd, i| app.dispatch_geocache(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 405,
    dispatch: |app, cmd, i| app.dispatch_georef(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 406,
    dispatch: |app, cmd, i| app.dispatch_gis(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 407,
    dispatch: |app, cmd, i| app.dispatch_geo_tools(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 408,
    dispatch: |app, cmd, i| app.dispatch_geo_panel(cmd, i),
});
inventory::submit!(AppCommandFamily {
    order: 409,
    dispatch: |app, cmd, i| app.dispatch_geo_surface(cmd, i),
});
