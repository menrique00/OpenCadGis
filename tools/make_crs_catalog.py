"""Genera crates/ocs_geo/src/crs/regional_catalog.json.gz: catalogo de sistemas de coordenadas
EPSG agrupados por region y pais para el selector de CRS.

Fuente: la base de datos EPSG que distribuye PROJ (proj.db, incluida en pyproj).
Uso (solo al actualizar el catalogo, no hace falta para compilar):
    python tools/make_crs_catalog.py

Por cada sistema se guarda: codigo, nombre, tipo, unidad, area de uso (texto y
rectangulo), paises, si es de uso mundial, nota de precision del datum y, solo
para los codigos que no estan en el crate `crs-definitions`, su definicion
PROJ.4 (con +towgs84) y su WKT ESRI para los archivos .prj.
"""
import glob, gzip, json, os, re, sqlite3, sys, warnings
from collections import defaultdict

import pyproj
from pyproj.transformer import TransformerGroup

warnings.filterwarnings("ignore")
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "crates", "ocs_geo", "src", "crs", "regional_catalog.json.gz")

# Proyecciones que soporta proj4rs (el motor de la aplicacion).
SUPPORTED = set("""aea aeqd cass cea col_urban eqc eqdc eqearth estmerc etmerc geocent geos gnom krovak labrd
laea latlong longlat lcc merc mill mod moll nzmg omerc ortho poly robin sinu somerc stere sterea tmerc tpers
utm webmerc""".split())

R_NA, R_CA, R_SA, R_EU, R_AF, R_ME, R_AS, R_OC, R_PO, R_W = (
    "Norteamérica", "Centroamérica y Caribe", "Sudamérica", "Europa", "África", "Oriente Medio",
    "Asia", "Oceanía y Pacífico", "Antártida y Ártico", "Mundial")
REGIONS = [R_W, R_NA, R_CA, R_SA, R_EU, R_AF, R_ME, R_AS, R_OC, R_PO]

# Prefijo del nombre del area EPSG -> (nombre en espanol, region).
C = {
 # Norteamerica
 "Canada": ("Canadá", R_NA), "USA": ("Estados Unidos", R_NA), "Mexico": ("México", R_NA),
 "Greenland": ("Groenlandia", R_NA), "Bermuda": ("Bermudas", R_NA), "St Pierre and Miquelon": ("San Pedro y Miquelón", R_NA),
 # Centroamerica y Caribe
 "Belize": ("Belice", R_CA), "Costa Rica": ("Costa Rica", R_CA), "El Salvador": ("El Salvador", R_CA),
 "Guatemala": ("Guatemala", R_CA), "Honduras": ("Honduras", R_CA), "Nicaragua": ("Nicaragua", R_CA), "Panama": ("Panamá", R_CA),
 "Cuba": ("Cuba", R_CA), "Dominican Republic": ("República Dominicana", R_CA), "Haiti": ("Haití", R_CA), "Jamaica": ("Jamaica", R_CA),
 "Puerto Rico": ("Puerto Rico", R_CA), "Bahamas": ("Bahamas", R_CA), "Barbados": ("Barbados", R_CA), "Anguilla": ("Anguila", R_CA),
 "Antigua": ("Antigua y Barbuda", R_CA), "Antigua and Barbuda": ("Antigua y Barbuda", R_CA), "Aruba": ("Aruba", R_CA),
 "Bonaire": ("Bonaire", R_CA), "Bonaire, St Eustatius and Saba": ("Bonaire", R_CA), "Curacao": ("Curazao", R_CA),
 "Cayman Islands": ("Islas Caimán", R_CA), "Dominica": ("Dominica", R_CA), "Grenada": ("Granada", R_CA),
 "Grenada and southern Grenadines": ("Granada", R_CA), "Guadeloupe": ("Guadalupe", R_CA), "Martinique": ("Martinica", R_CA),
 "Montserrat": ("Montserrat", R_CA), "St Kitts and Nevis": ("San Cristóbal y Nieves", R_CA), "St Lucia": ("Santa Lucía", R_CA),
 "St Vincent and the Grenadines": ("San Vicente y las Granadinas", R_CA), "Trinidad and Tobago": ("Trinidad y Tobago", R_CA),
 "Turks and Caicos Islands": ("Islas Turcas y Caicos", R_CA), "Virgin Islands, British": ("Islas Vírgenes Británicas", R_CA),
 "Virgin Islands, US": ("Islas Vírgenes de EE. UU.", R_CA), "St Barthelemy": ("San Bartolomé", R_CA), "St Martin": ("San Martín", R_CA),
 "St Maarten": ("San Martín", R_CA),
 # Sudamerica
 "Argentina": ("Argentina", R_SA), "Bolivia": ("Bolivia", R_SA), "Brazil": ("Brasil", R_SA), "Chile": ("Chile", R_SA),
 "Colombia": ("Colombia", R_SA), "Ecuador": ("Ecuador", R_SA), "Guyana": ("Guyana", R_SA), "French Guiana": ("Guayana Francesa", R_SA),
 "Paraguay": ("Paraguay", R_SA), "Peru": ("Perú", R_SA), "Suriname": ("Surinam", R_SA), "Uruguay": ("Uruguay", R_SA),
 "Venezuela": ("Venezuela", R_SA), "Falkland Islands": ("Islas Malvinas", R_SA), "South Georgia": ("Georgias del Sur", R_SA),
 "South Georgia and the South Sandwich Islands": ("Georgias del Sur", R_SA),
 # Europa
 "Aaland Islands": ("Islas Åland", R_EU), "Albania": ("Albania", R_EU), "Andorra": ("Andorra", R_EU), "Austria": ("Austria", R_EU),
 "Belarus": ("Bielorrusia", R_EU), "Belgium": ("Bélgica", R_EU), "Bosnia and Herzegovina": ("Bosnia y Herzegovina", R_EU),
 "Bulgaria": ("Bulgaria", R_EU), "Channel Islands": ("Islas del Canal", R_EU), "Croatia": ("Croacia", R_EU), "Cyprus": ("Chipre", R_EU),
 "Czechia": ("Chequia", R_EU), "Denmark": ("Dinamarca", R_EU), "Estonia": ("Estonia", R_EU), "Faroe Islands": ("Islas Feroe", R_EU),
 "Finland": ("Finlandia", R_EU), "France": ("Francia", R_EU), "Germany": ("Alemania", R_EU), "Gibraltar": ("Gibraltar", R_EU),
 "Greece": ("Grecia", R_EU), "Holy See (Vatican City State)": ("Vaticano", R_EU), "Hungary": ("Hungría", R_EU), "Iceland": ("Islandia", R_EU),
 "Ireland": ("Irlanda", R_EU), "Isle of Man": ("Isla de Man", R_EU), "Italy": ("Italia", R_EU), "Jan Mayen": ("Noruega", R_EU),
 "Kosovo": ("Kosovo", R_EU), "Latvia": ("Letonia", R_EU), "Liechtenstein": ("Liechtenstein", R_EU), "Lithuania": ("Lituania", R_EU),
 "Luxembourg": ("Luxemburgo", R_EU), "Malta": ("Malta", R_EU), "Moldova": ("Moldavia", R_EU), "Monaco": ("Mónaco", R_EU),
 "Montenegro": ("Montenegro", R_EU), "Netherlands": ("Países Bajos", R_EU), "North Macedonia": ("Macedonia del Norte", R_EU),
 "Norway": ("Noruega", R_EU), "Norway, Svalbard and Jan Mayen": ("Noruega", R_EU), "Poland": ("Polonia", R_EU),
 "Portugal": ("Portugal", R_EU), "Azores": ("Portugal", R_EU), "Romania": ("Rumanía", R_EU), "Russia": ("Rusia", R_EU),
 "San Marino": ("San Marino", R_EU), "Serbia": ("Serbia", R_EU), "Serbia and Kosovo": ("Serbia", R_EU), "Slovakia": ("Eslovaquia", R_EU),
 "Slovenia": ("Eslovenia", R_EU), "Spain": ("España", R_EU), "Spain and Gibraltar": ("España", R_EU), "Sweden": ("Suecia", R_EU),
 "Switzerland": ("Suiza", R_EU), "UK": ("Reino Unido", R_EU), "Ukraine": ("Ucrania", R_EU),
 # Africa
 "Algeria": ("Argelia", R_AF), "Angola": ("Angola", R_AF), "Benin": ("Benín", R_AF), "Botswana": ("Botsuana", R_AF),
 "Burkina Faso": ("Burkina Faso", R_AF), "Burundi": ("Burundi", R_AF), "Cameroon": ("Camerún", R_AF), "Cape Verde": ("Cabo Verde", R_AF),
 "Central African Republic": ("República Centroafricana", R_AF), "Chad": ("Chad", R_AF), "Comoros": ("Comoras", R_AF),
 "Congo": ("Congo", R_AF), "Congo DR (Zaire)": ("R. D. del Congo", R_AF), "DR Congo (Zaire)": ("R. D. del Congo", R_AF),
 "Cote d'Ivoire (Ivory Coast)": ("Costa de Marfil", R_AF), "Djibouti": ("Yibuti", R_AF), "Egypt": ("Egipto", R_AF),
 "Equatorial Guinea": ("Guinea Ecuatorial", R_AF), "Eritrea": ("Eritrea", R_AF), "Eswatini": ("Esuatini", R_AF), "Ethiopia": ("Etiopía", R_AF),
 "Gabon": ("Gabón", R_AF), "Gambia": ("Gambia", R_AF), "Ghana": ("Ghana", R_AF), "Guinea": ("Guinea", R_AF), "Guinea-Bissau": ("Guinea-Bisáu", R_AF),
 "Kenya": ("Kenia", R_AF), "Lesotho": ("Lesoto", R_AF), "Liberia": ("Liberia", R_AF), "Libya": ("Libia", R_AF), "Madagascar": ("Madagascar", R_AF),
 "Malawi": ("Malaui", R_AF), "Mali": ("Malí", R_AF), "Mauritania": ("Mauritania", R_AF), "Mauritius": ("Mauricio", R_AF),
 "Mayotte": ("Mayotte", R_AF), "Morocco": ("Marruecos", R_AF), "Mozambique": ("Mozambique", R_AF), "Namibia": ("Namibia", R_AF),
 "Niger": ("Níger", R_AF), "Nigeria": ("Nigeria", R_AF), "Reunion": ("Reunión", R_AF), "Rwanda": ("Ruanda", R_AF),
 "Sao Tome and Principe": ("Santo Tomé y Príncipe", R_AF), "Senegal": ("Senegal", R_AF), "Seychelles": ("Seychelles", R_AF),
 "Sierra Leone": ("Sierra Leona", R_AF), "Somalia": ("Somalia", R_AF), "South Africa": ("Sudáfrica", R_AF), "South Sudan": ("Sudán del Sur", R_AF),
 "St Helena": ("Santa Elena", R_AF), "St Helena, Ascension and Tristan da Cunha": ("Santa Elena", R_AF), "Sudan": ("Sudán", R_AF),
 "Tanzania": ("Tanzania", R_AF), "Togo": ("Togo", R_AF), "Tunisia": ("Túnez", R_AF), "Uganda": ("Uganda", R_AF),
 "Western Sahara": ("Sáhara Occidental", R_AF), "Zambia": ("Zambia", R_AF), "Zimbabwe": ("Zimbabue", R_AF),
 # Oriente Medio
 "Bahrain": ("Baréin", R_ME), "Iran": ("Irán", R_ME), "Iraq": ("Irak", R_ME), "Israel": ("Israel", R_ME), "Jordan": ("Jordania", R_ME),
 "Kuwait": ("Kuwait", R_ME), "Lebanon": ("Líbano", R_ME), "Oman": ("Omán", R_ME), "Palestine Territory": ("Palestina", R_ME),
 "Qatar": ("Catar", R_ME), "Saudi Arabia": ("Arabia Saudí", R_ME), "Syria": ("Siria", R_ME), "Turkey": ("Turquía", R_ME),
 "UAE": ("Emiratos Árabes Unidos", R_ME), "Yemen": ("Yemen", R_ME),
 # Asia
 "Afghanistan": ("Afganistán", R_AS), "Armenia": ("Armenia", R_AS), "Azerbaijan": ("Azerbaiyán", R_AS), "Bangladesh": ("Bangladés", R_AS),
 "Bhutan": ("Bután", R_AS), "Brunei": ("Brunéi", R_AS), "Cambodia": ("Camboya", R_AS), "China": ("China", R_AS), "Macao": ("China", R_AS),
 "East Timor": ("Timor Oriental", R_AS), "Georgia": ("Georgia", R_AS), "India": ("India", R_AS), "Indonesia": ("Indonesia", R_AS),
 "Japan": ("Japón", R_AS), "Kazakhstan": ("Kazajistán", R_AS), "Korea, Republic of (South Korea)": ("Corea del Sur", R_AS),
 "Korea, Democratic People's Republic of (North Korea)": ("Corea del Norte", R_AS), "Kyrgyzstan": ("Kirguistán", R_AS),
 "Laos": ("Laos", R_AS), "Malaysia": ("Malasia", R_AS), "Maldives": ("Maldivas", R_AS), "Mongolia": ("Mongolia", R_AS),
 "Myanmar (Burma)": ("Myanmar", R_AS), "Nepal": ("Nepal", R_AS), "Pakistan": ("Pakistán", R_AS), "Philippines": ("Filipinas", R_AS),
 "Singapore": ("Singapur", R_AS), "Sri Lanka": ("Sri Lanka", R_AS), "Taiwan": ("Taiwán", R_AS), "Tajikistan": ("Tayikistán", R_AS),
 "Thailand": ("Tailandia", R_AS), "Turkmenistan": ("Turkmenistán", R_AS), "Uzbekistan": ("Uzbekistán", R_AS), "Vietnam": ("Vietnam", R_AS),
 "British Indian Ocean Territory": ("Territorio Británico del Océano Índico", R_AS),
 # Oceania y Pacifico
 "American Samoa": ("Samoa Americana", R_OC), "Australia": ("Australia", R_OC), "Christmas Island": ("Isla de Navidad", R_OC),
 "Cocos (Keeling) Islands": ("Islas Cocos", R_OC), "Cook Islands": ("Islas Cook", R_OC), "Fiji": ("Fiyi", R_OC),
 "French Polynesia": ("Polinesia Francesa", R_OC), "Guam": ("Guam", R_OC), "Johnston Island": ("Atolón Johnston", R_OC),
 "Kiribati": ("Kiribati", R_OC), "Marshall Islands": ("Islas Marshall", R_OC), "Republic of Marshall Islands": ("Islas Marshall", R_OC),
 "Micronesia": ("Micronesia", R_OC), "Federated States of Micronesia": ("Micronesia", R_OC), "Midway Islands": ("Islas Midway", R_OC),
 "Nauru": ("Nauru", R_OC), "New Caledonia": ("Nueva Caledonia", R_OC), "New Zealand": ("Nueva Zelanda", R_OC), "Niue": ("Niue", R_OC),
 "Norfolk Island": ("Isla Norfolk", R_OC), "Northern Mariana Islands": ("Islas Marianas del Norte", R_OC),
 "Northern Marianas": ("Islas Marianas del Norte", R_OC), "Palau": ("Palaos", R_OC), "Republic of Palau": ("Palaos", R_OC),
 "Papua New Guinea": ("Papúa Nueva Guinea", R_OC), "Pitcairn": ("Islas Pitcairn", R_OC), "Samoa": ("Samoa", R_OC),
 "Solomon Islands": ("Islas Salomón", R_OC), "Tokelau": ("Tokelau", R_OC), "Tonga": ("Tonga", R_OC), "Tuvalu": ("Tuvalu", R_OC),
 "Vanuatu": ("Vanuatu", R_OC), "Wake": ("Isla Wake", R_OC), "Wallis and Futuna": ("Wallis y Futuna", R_OC),
 # Antartida y Artico
 "Antarctica": ("Antártida", R_PO), "French Southern Territories": ("Tierras Australes Francesas", R_PO),
 "French Southern and Antarctic Territories": ("Tierras Australes Francesas", R_PO),
 "Heard Island and McDonald Islands": ("Islas Heard y McDonald", R_PO), "Bouvet Island": ("Isla Bouvet", R_PO),
}
ALIASES = {"US": "USA", "USA (all states)": "USA", "Idaho": "USA", "Nebraska": "USA", "Navajo Nation": "USA",
           "Japan excluding northern main province": "Japan", "Japan onshore excluding northern main province": "Japan",
           "Colombia region 1": "Colombia", "Colombia region 2": "Colombia", "Colombia region 3": "Colombia", "Colombia region 4": "Colombia",
           "Colombia region 5": "Colombia", "Colombia region 6": "Colombia", "Colombia region 7": "Colombia", "Colombia region 8": "Colombia"}


def country_of_prefix(prefix):
    p = ALIASES.get(prefix, prefix)
    return C[p][0] if p in C else None


# Nombres largos que usan las descripciones de area EPSG.
LONG = {"United States (USA)": "USA", "United States Minor Outlying Islands": "Johnston Island", "Russian Federation": "Russia",
        "Brunei Darussalam": "Brunei", "Papua New Guinea (PNG)": "Papua New Guinea", "United Kingdom (UK)": "UK",
        "Czech Republic": "Czechia", "Syrian Arab Republic": "Syria", "Viet Nam": "Vietnam", "Libyan Arab Jamahiriya": "Libya",
        "Democratic Republic of the Congo (Zaire)": "DR Congo (Zaire)", "Republic of the Congo": "Congo",
        "Republic of Korea (South Korea)": "Korea, Republic of (South Korea)",
        "Democratic People's Republic of Korea (North Korea)": "Korea, Democratic People's Republic of (North Korea)",
        "United Arab Emirates (UAE)": "UAE", "Macedonia": "North Macedonia", "Swaziland": "Eswatini", "Burma": "Myanmar (Burma)",
        "Myanmar": "Myanmar (Burma)", "Timor-Leste": "East Timor", "Cote d'Ivoire": "Cote d'Ivoire (Ivory Coast)",
        "Ivory Coast": "Cote d'Ivoire (Ivory Coast)", "Falkland Islands (Malvinas)": "Falkland Islands", "Svalbard": "Norway",
        "Hong Kong": "China", "Kyrgyz Republic": "Kyrgyzstan", "Tajikstan": "Tajikistan", "Gaza Strip": "Palestine Territory",
        "West Bank": "Palestine Territory", "Moldova, Republic of": "Moldova", "Iran, Islamic Republic of": "Iran"}
_NAMES = sorted(set(C) | set(LONG), key=len, reverse=True)
_RX = re.compile(r"(?<![A-Za-z])(" + "|".join(re.escape(n) for n in _NAMES) + r")(?![A-Za-z])")


def countries_in_text(text):
    """Paises citados en la descripcion del area (nombre mas largo primero)."""
    out = set()
    for m in _RX.finditer(text or ""):
        k = LONG.get(m.group(1), m.group(1))
        cn = country_of_prefix(k)
        if cn:
            out.add(cn)
    return out


def boxes(w, s, e, n):
    """Rectangulos [w,s,e,n]; los que cruzan el antimeridiano se parten en dos."""
    if w is None:
        return []
    if w <= e:
        return [(w, s, e, n)]
    return [(w, s, 180.0, n), (-180.0, s, e, n)]


def overlap(a, b, margin=0.25):
    return a[0] < b[2] - margin and b[0] < a[2] - margin and a[1] < b[3] - margin and b[1] < a[3] - margin


def main():
    db = os.path.join(pyproj.datadir.get_data_dir(), "proj.db")
    con = sqlite3.connect(db)
    version = dict(con.execute("select key, value from metadata").fetchall()).get("EPSG.VERSION", "?")

    # Rectangulos de cada pais: areas EPSG cuyo nombre empieza por el pais.
    cboxes = defaultdict(list)
    for name, s, w, n, e in con.execute("select name, south_lat, west_lon, north_lat, east_lon from extent where auth_name='EPSG' and deprecated=0"):
        cn = country_of_prefix(name.split(" - ")[0].strip())
        if cn and (e - w if w <= e else e + 360 - w) < 120:
            cboxes[cn].extend(boxes(w, s, e, n))

    # Codigos ya presentes en crs-definitions (su proj4 esta validado contra pyproj).
    known = set()
    for f in glob.glob(os.path.expanduser("~/.cargo/registry/src/*/crs-definitions-0.6*/src/defs.rs")):
        known |= {int(m) for m in re.findall(r"(?m)^EPSG_(\d+)\|", open(f, encoding="utf8").read())}
    print("crs-definitions:", len(known), "codigos", file=sys.stderr)

    codes = [("P", r[0]) for r in con.execute("select code from projected_crs where auth_name='EPSG' and deprecated=0")]
    codes += [("G", r[0]) for r in con.execute("select code from geodetic_crs where auth_name='EPSG' and deprecated=0 and type='geographic 2D'")]

    usage_names = defaultdict(list)
    for code, name in con.execute("""select u.object_code, e.name from usage u join extent e
            on e.auth_name=u.extent_auth_name and e.code=u.extent_code
            where u.object_auth_name='EPSG' and u.object_table_name in ('projected_crs','geodetic_crs')"""):
        usage_names[int(code)].append(name)

    datum_cache = {}

    def datum_info(geod):
        """(nota, towgs84) del datum respecto a WGS84."""
        if geod is None:
            return "", None
        key = geod.to_epsg() or geod.name
        if key in datum_cache:
            return datum_cache[key]
        note, tow = "", None
        try:
            tg = TransformerGroup(geod, pyproj.CRS.from_epsg(4326), always_xy=True)
            best = tg.transformers[0] if tg.transformers else None
            acc_best = best.accuracy if best and best.accuracy and best.accuracy > 0 else None
            unavailable_better = any((op.accuracy or 99) < (acc_best or 99) for op in tg.unavailable_operations)
            if best is None or "allpark" in (best.description or ""):
                note = "aprox"
            elif unavailable_better:
                note = "rejilla"
            if best is not None:
                for t in tg.transformers:
                    pj = t.to_proj4() or ""
                    if "grids" in pj:
                        continue
                    m = re.search(r"\+proj=helmert([^+]*(?:\+(?!step)[^+]*)*)", pj)
                    if not m:
                        if "+proj=cart" in pj:
                            continue  # p.ej. Molodensky-Badekas: probar la siguiente
                        if "allpark" not in (t.description or ""):
                            tow = [0, 0, 0]
                        break
                    step = m.group(0)
                    g = lambda k: float(re.search(r"\+%s=(-?[\d.eE+-]+)" % k, step).group(1)) if re.search(r"\+%s=" % k, step) else 0.0
                    p = [g("x"), g("y"), g("z"), g("rx"), g("ry"), g("rz"), g("s")]
                    if "coordinate_frame" in step:
                        p[3:6] = [-v for v in p[3:6]]
                    if "+inv" in step:
                        p = [-v for v in p]
                    tow = p if any(p[3:]) else p[:3]
                    break
        except Exception:
            note = "aprox"
        datum_cache[key] = (note, tow)
        return note, tow

    regions_of = {}
    for en, (es, reg) in C.items():
        regions_of[es] = reg

    out, skipped = [], 0
    areas, area_idx = [], {}
    countries_used = set()
    for kind, code in codes:
        code = int(code)
        try:
            crs = pyproj.CRS.from_epsg(code)
            p4 = crs.to_proj4() or ""
        except Exception:
            skipped += 1
            continue
        proj = next((t.split("=")[1] for t in p4.split() if t.startswith("+proj=")), "")
        if proj not in SUPPORTED or (code not in known and "+R_A" in p4):
            skipped += 1  # +R_A (esfera autalica) no lo interpreta proj4rs
            continue
        aou = crs.area_of_use
        w, s, e, n, aname = (aou.west, aou.south, aou.east, aou.north, aou.name) if aou else (-180, -90, 180, 90, "World")
        unit = (crs.axis_info[0].unit_name if crs.axis_info else "") or ""
        unit = {"metre": "m", "degree": "°", "US survey foot": "ftUS", "foot": "ft", "Clarke's foot": "ft Clarke",
                "British foot (Sears 1922)": "ft Sears", "Gold Coast foot": "ft GC", "Indian yard": "yd Ind", "link": "link",
                "Clarke's link": "link", "German legal metre": "m GLM", "chain": "chain", "British chain (Sears 1922)": "chain"}.get(unit, unit)
        note, tow = datum_info(crs.geodetic_crs)

        span = (e - w) if w <= e else (e + 360 - w)
        shorts = usage_names.get(code, [])
        world = span > 300 or any(s_.startswith("World") for s_ in shorts) and span > 60
        cs = {cn for cn in (country_of_prefix(s_.split(" - ")[0].strip()) for s_ in shorts) if cn}
        if not cs and span <= 300:
            cs = countries_in_text(aname)
        if not cs and not world:
            mine = boxes(w, s, e, n)
            for cn, bl in cboxes.items():
                if any(overlap(a, b) for a in mine for b in bl):
                    cs.add(cn)
        if 32601 <= code <= 32660 or 32701 <= code <= 32760 or code in (4326, 3857, 3395, 4258, 4269):
            world = True
        countries_used |= cs

        if aname not in area_idx:
            area_idx[aname] = len(areas)
            areas.append(aname)
        rec = {"c": code, "n": crs.name, "k": kind, "u": unit, "a": area_idx[aname],
               "b": [round(w, 4), round(s, 4), round(e, 4), round(n, 4)], "p": sorted(cs)}
        if world:
            rec["w"] = 1
        if note:
            rec["d"] = note
        if code not in known:
            # proj4rs no tiene las rejillas NADCON: NAD27 con su Helmert medio (EPSG:1173, ~10 m).
            pj = p4.replace(" +type=crs", "").replace("+datum=NAD27", "+ellps=clrk66 +towgs84=-8,160,176")
            if "+towgs84" not in pj and "+datum=" not in pj and tow is not None and any(tow):
                pj += " +towgs84=" + ",".join("%g" % v for v in tow)
            rec["j"] = pj
            try:
                rec["t"] = crs.to_wkt("WKT1_ESRI")
            except Exception:
                pass
        out.append(rec)

    # Paises: indices compactos.
    names = sorted(countries_used, key=lambda x: x.lower())
    idx = {c: i for i, c in enumerate(names)}
    for r in out:
        r["p"] = [idx[c] for c in r["p"]]
    doc = {
        "version": "EPSG " + version,
        "regions": REGIONS,
        "countries": [[c, REGIONS.index(regions_of[c])] for c in names],
        "areas": areas,
        "crs": out,
    }
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    raw = json.dumps(doc, ensure_ascii=False, separators=(",", ":")).encode("utf8")
    with gzip.open(OUT, "wb", compresslevel=9) as f:
        f.write(raw)
    print("sistemas:", len(out), "omitidos:", skipped, "paises:", len(names), "nuevos (no en crs-definitions):",
          sum(1 for r in out if "j" in r), "| json", round(len(raw) / 1e6, 2), "MB, gz", round(os.path.getsize(OUT) / 1e6, 2), "MB")


if __name__ == "__main__":
    main()
