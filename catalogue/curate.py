#!/usr/bin/env python3
"""Propose catalogue entries from the NASA Image Library.

Searches each category's queries/albums on images-api.nasa.gov, keeps images
whose original is large and suits wide screens (same scoring as the Rust
`imaging::score`), and writes:

  catalogue/proposed.json  every candidate with its scores
  catalogue/review.html    a contact sheet for the owner to review

Then, after review, `--merge decisions.json` writes catalogue.json from the
accepted ids and bumps the version. `--accept-all` skips review (used for the
unreviewed starter catalogue).

Standard library only. Polite: one request at a time with a short delay.
"""

from __future__ import annotations

import argparse
import datetime as dt
import html
import json
import re
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

API = "https://images-api.nasa.gov"
HERE = Path(__file__).resolve().parent
UA = "deep-field-unofficial-curation (+https://github.com/cosemobor/deep-field)"

# Category id -> (display name, [seed search queries], [album names])
# Named seeds: famous targets/scenes; the top results of each query are screened.
CATEGORIES: dict[str, tuple[str, list[str], list[str]]] = {
    "galaxies_nebulae": ("Galaxies & nebulae", [
        'Pillars of Creation',
        'Carina Nebula',
        'Orion Nebula',
        'Crab Nebula',
        'Helix Nebula',
        'Ring Nebula',
        'Southern Ring Nebula',
        'Eagle Nebula',
        'Lagoon Nebula',
        'Horsehead Nebula',
        'Tarantula Nebula',
        "Cat's Eye Nebula",
        'Andromeda Galaxy',
        'Whirlpool Galaxy',
        'Sombrero Galaxy',
        'Pinwheel Galaxy',
        'Cartwheel Galaxy',
        "Stephan's Quintet",
        'Antennae Galaxies',
        'Large Magellanic Cloud',
        'Small Magellanic Cloud',
        'Westerlund 2',
        'Butterfly Nebula',
        'Bubble Nebula',
        'Veil Nebula',
        'Rho Ophiuchi',
        'Cosmic Cliffs',
        'Phantom Galaxy',
        'Hubble Ultra Deep Field',
        'Trifid Nebula',
        'Omega Nebula',
        'Cygnus Loop',
        'Cassiopeia A',
        'Centaurus A',
        'Triangulum Galaxy',
        'Black Eye Galaxy',
        'Cigar Galaxy M82',
        'Messier 87',
        'Milky Way galactic center',
        'Sculptor Galaxy',
        'Tadpole Galaxy',
        'Eta Carinae',
        'Serpens Nebula',
        'Flame Nebula',
        'Heart Nebula',
        'North America Nebula',
        'Rosette Nebula',
        'Cone Nebula',
        'Dumbbell Nebula',
        'Owl Nebula',
    ], []),
    "hubble": ("Hubble", [
        'hubble Pillars of Creation',
        'hubble Carina Nebula',
        'hubble Orion Nebula',
        'hubble Crab Nebula',
        'hubble Helix Nebula',
        'hubble Ring Nebula',
        'hubble Eagle Nebula',
        'hubble Lagoon Nebula',
        'hubble Horsehead Nebula',
        'hubble Tarantula Nebula',
        "hubble Cat's Eye Nebula",
        'hubble Andromeda Galaxy',
        'hubble Whirlpool Galaxy',
        'hubble Sombrero Galaxy',
        'hubble Pinwheel Galaxy',
        'hubble Cartwheel Galaxy',
        "hubble Stephan's Quintet",
        'hubble Antennae Galaxies',
        'hubble Butterfly Nebula',
        'hubble Bubble Nebula',
        'hubble Veil Nebula',
        'hubble Ultra Deep Field',
        'hubble Extreme Deep Field',
        'hubble Centaurus A',
        'hubble Triangulum Galaxy',
        'hubble Black Eye Galaxy',
        'hubble Cigar Galaxy',
        'hubble M87 jet',
        'hubble Eta Carinae',
        'hubble Omega Centauri',
        'hubble globular cluster',
        'hubble spiral galaxy',
        'hubble galaxy cluster',
        'hubble gravitational lens',
        'hubble Jupiter',
        'hubble Saturn',
        'hubble Mars',
        'hubble Neptune',
        'hubble Uranus',
        'hubble supernova remnant',
        'hubble planetary nebula',
        'hubble Sculptor Galaxy',
        'hubble Tadpole Galaxy',
        'hubble Trifid Nebula',
        'hubble Hourglass Nebula',
        'hubble Red Spider Nebula',
        'hubble Southern Crab Nebula',
        'hubble Westerlund 2',
        'hubble Hubble Legacy Field',
    ], []),
    "webb": ("Webb", [
        'webb Cosmic Cliffs',
        'webb Southern Ring Nebula',
        "webb Stephan's Quintet",
        'webb Carina Nebula',
        'webb SMACS 0723 deep field',
        'webb Pillars of Creation',
        'webb Cartwheel Galaxy',
        'webb Tarantula Nebula',
        'webb Phantom Galaxy',
        'webb Orion Nebula',
        'webb Ring Nebula',
        'webb Cassiopeia A',
        'webb Jupiter',
        'webb Neptune',
        'webb Uranus',
        'webb Saturn',
        'webb Rho Ophiuchi',
        "webb Pandora's Cluster",
        'webb Sombrero Galaxy',
        'webb Whirlpool Galaxy',
        'webb Butterfly Nebula',
        'webb Crab Nebula',
        'webb Westerlund 1',
        'webb Westerlund 2',
        'webb NGC 346',
        'webb Lynds 483',
        'webb Wolf-Rayet WR 124',
        "webb Cat's Eye Nebula",
        'webb Herbig-Haro 211',
        'webb Sagittarius C',
        'webb Sagittarius B2',
        'webb Webb deep field',
        'webb galaxy cluster',
        'webb Antennae',
        'webb Lyra',
        'webb Trifid Nebula',
        'webb Pismis 24',
        'webb Serpens Nebula',
        'webb Andromeda Galaxy',
        'webb Large Magellanic Cloud',
        'webb exoplanet atmosphere',
        'webb Flame Nebula',
        'webb Horsehead Nebula',
        'webb NGC 604',
        'webb Sunburst Arc',
        'webb Cosmic Owl',
        "webb Hoag's Object",
        'webb Apep',
        'webb Fomalhaut',
        'webb Cygnus X',
    ], []),
    "earth": ("Earth from space", [
        'Sahara',
        'Himalaya',
        'Bahamas',
        'Great Barrier Reef',
        'Amazon river',
        'Grand Canyon',
        'hurricane from space',
        'Earth limb',
        'Nile delta',
        'Icelandic glacier',
        'Mount Everest from space',
        'Namib desert',
        'Richat Structure',
        'Lake Eyre',
        'Mississippi delta',
        'Persian Gulf',
        'Red Sea',
        'Alps from space',
        'Greenland ice',
        'Antarctica',
        'Lake Baikal',
        'Yellowstone',
        'Mount Fuji',
        'Italy from space',
        'Florida from space',
        'Nile River',
        'Ganges delta',
        'Okavango Delta',
        'Lake Chad',
        'Kamchatka volcano',
        'Etna eruption',
        'Hawaii volcano',
        'Galapagos',
        'Maldives atolls',
        'Dubai',
        'Strait of Gibraltar',
        'Tibetan plateau',
        'Gobi desert',
        'Taklamakan',
        'Atacama',
        'Andes',
        'Patagonia glacier',
        'Alaska glacier',
        'Svalbard',
        'Tornado cloud ISS',
        'typhoon ISS',
        'sunset Earth horizon ISS',
        'Earth horizon ISS',
        'phytoplankton bloom',
        'Aral Sea',
        'Dead Sea',
        'Rub al Khali',
        'Earth from Apollo',
        'Earth Blue Marble',
    ], []),
    "planets_moons": ("Planets & moons", [
        'Jupiter Great Red Spot',
        'Jupiter Juno',
        'Saturn rings Cassini',
        'Saturn hexagon',
        'Earth and Moon from Cassini',
        'Pale Blue Dot',
        'Pluto New Horizons',
        'Pluto Charon',
        'Europa',
        'Enceladus plumes',
        'Io volcano',
        'Titan',
        'Neptune Voyager',
        'Uranus rings',
        'Venus Mariner',
        'Venus Magellan',
        'Mercury Messenger',
        'Ceres Dawn',
        'Vesta Dawn',
        'Ganymede',
        'Callisto',
        'Triton',
        'Saturn Cassini storm',
        'Saturn moons',
        'Jupiter Voyager',
        'Jupiter moons Galileo',
        'Mimas',
        'Iapetus',
        'Rhea',
        'Dione',
        'Phobos',
        'Deimos',
        'comet 67P Rosetta',
        'Arrokoth',
        'Bennu',
        'Ryugu',
        'Eros',
        'Charon',
        'Mercury surface',
        'Venus clouds',
        'Uranus Hubble',
        'Neptune Hubble',
        'Saturn Hubble',
        'Jupiter Hubble',
        'Saturn aurora',
        'Jupiter aurora',
        'Saturn rings shadow',
        'Titan lakes',
        'Enceladus',
        'Jupiter south pole',
    ], []),
    "mars": ("Mars", [
        'Gale Crater',
        'Mount Sharp',
        'Valles Marineris',
        'Olympus Mons',
        'Jezero Crater',
        'Victoria Crater',
        'Mars sunset',
        'Mars dust devil',
        'Mars dunes HiRISE',
        'Mars polar ice cap',
        'Endurance crater',
        'Curiosity panorama',
        'Perseverance panorama',
        'Opportunity panorama',
        'Spirit rover Columbia Hills',
        'Mars Reconnaissance Orbiter HiRISE',
        'Mars gullies',
        'Mars recurring slope lineae',
        'Mars north pole',
        'Mars south pole',
        'Mars Viking',
        'Mars Global Surveyor',
        'Mars Odyssey THEMIS',
        'Mars Express',
        'Mars Hellas',
        'Mars Tharsis',
        'Mars canyon',
        'Mars river delta',
        'Mars layered rocks',
        'Mars sand dunes',
        'Mars clouds',
        'Mars Phobos',
        'Mars Cerberus Fossae',
        'Mars crater lake',
        'Mars Arsia Mons',
        'Mars Gusev Crater',
        'Mars Meridiani',
        'Mars Mawrth Vallis',
        'Mars Nili Fossae',
        'Mars avalanche',
        'Mars sunrise',
        'Mars selfie',
        'Mars blue sunset',
        'Mars Kimberley',
        'Mars Yellowknife Bay',
        'Mars Pahrump Hills',
        'Mars Glen Torridon',
        'Mars Santa Maria crater',
        'Mars Eberswalde',
    ], []),
    "moon": ("The Moon", [
        'Earthrise',
        'Blue Marble',
        'lunar far side',
        'Tycho crater',
        'Copernicus crater',
        'full moon',
        'lunar eclipse',
        'supermoon',
        'LRO south pole',
        'Moon from International Space Station',
        'Moon crescent',
        'Moon limb',
        'Moon Earth horizon',
        'Apollo 8 Earthrise',
        'Apollo 17 Blue Marble',
        'Apollo lunar panorama',
        'Apollo moon surface',
        'Orientale basin',
        'Mare Imbrium',
        'Aristarchus crater',
        'Shackleton crater',
        'lunar south pole',
        'lunar north pole',
        'Moon mosaic',
        'LRO Earthrise',
        'Moon Galileo',
        'Moon Clementine',
        'Moon Chandrayaan',
        'Moon GRAIL',
        'lunar craters',
        'moon phases',
        'Moon blood moon',
        'Moon rising',
        'Moon setting',
        'Moon over Earth',
        'Lunar Reconnaissance Orbiter',
        'Moon highlands',
        'Moon Apollo 11 site',
        'Apollo 15 Hadley Rille',
        'Apollo 12 surveyor',
        'Moon Orion flyby',
        'Artemis I Moon',
        'Artemis I Earthrise',
        'Artemis II Moon',
        'Moon far side Orion',
        'Moon Mare Tranquillitatis',
        'Moon Mare Serenitatis',
        'Moon Clavius',
        'Moon Plato crater',
        'Moon Hadley',
    ], []),
    "sun": ("The Sun", [
        'SDO solar flare',
        'solar prominence',
        'coronal mass ejection',
        'total solar eclipse 2017',
        'total solar eclipse 2024',
        'solar corona',
        'sunspot',
        'Parker Solar Probe Venus',
        'SDO ultraviolet',
        'SDO extreme ultraviolet Sun',
        'solar eruption',
        'X-class flare',
        'solar filament',
        'coronal hole',
        'Sun SOHO',
        'Sun STEREO',
        'solar eclipse diamond ring',
        'annular solar eclipse',
        'solar eclipse from space',
        'solar eclipse corona',
        'Sun active region',
        'solar loops',
        'solar granulation',
        'Sun magnetic field',
        'Solar Orbiter',
        'Sun Hinode',
        'Sun IRIS',
        'transit of Venus',
        'transit of Mercury',
        'Sun ISS',
        'sunrise ISS',
        'Sun SDO 304',
        'Sun SDO 171',
        'Sun SDO 193',
        'Sun SDO 131',
        'Sun SDO 335',
        'Sun SDO 211',
        'Sun SDO 94',
        'Sun SDO 1600',
        'sun eruption video still',
        'solar maximum',
        'solar cycle',
        'Sun sunspots HMI',
        'Sun flare 2024',
        'Sun flare 2017',
        'Sun flare 2014',
        'Sun flare 2012',
        'Sun prominence 2012',
        'Sun CME 2012',
        'Sun solar wind',
    ], []),
    "aurora_night": ("Auroras & Earth at night", [
        'Aurora Australis ISS',
        'Aurora Borealis ISS',
        'Earth at night Europe',
        'city lights from ISS',
        'airglow',
        'Milky Way over Earth',
        'aurora from space station',
        'aurora curtains ISS',
        'aurora green ISS',
        'aurora and Milky Way ISS',
        'Earth at night Asia',
        'Earth at night United States',
        'Earth at night Egypt Nile',
        'Earth at night Italy',
        'Earth at night Japan',
        'Earth at night India',
        'Earth at night Africa',
        'Earth at night Brazil',
        'Earth at night Australia',
        'Earth at night Middle East',
        'Earth at night Mediterranean',
        'Earth at night New York',
        'Earth at night Los Angeles',
        'Earth at night Paris',
        'Earth at night London',
        'Earth at night Moscow',
        'Earth at night Tokyo',
        'Earth at night Cairo',
        'Earth at night Chicago',
        'Earth at night Houston',
        'Earth at night Florida',
        'Earth at night Korea',
        'Earth at night Persian Gulf',
        'Earth at night Great Lakes',
        'Earth at night fires',
        'Earth at night lightning',
        'lightning storm ISS',
        'noctilucent clouds',
        'moonlit clouds ISS',
        'stars and Earth limb ISS',
        'night time lapse ISS',
        'sprites ISS',
        'aurora over Canada ISS',
        'aurora Antarctica ISS',
        'aurora Southern Lights',
        'STEVE aurora',
        'city lights Nile',
        'Earth at night Iceland',
        'Earth at night Spain',
        'Earth at night Texas',
    ], []),
    "spacecraft": ("Spacecraft", [
        'space shuttle in orbit',
        'space shuttle payload bay Earth',
        'space shuttle Atlantis docked',
        'space shuttle Endeavour docked station',
        'space shuttle Discovery flyaround',
        'space shuttle approaches International Space Station',
        'space shuttle rendezvous pitch maneuver',
        'space shuttle Earth limb',
        'Hubble Space Telescope servicing mission orbit',
        'Hubble Space Telescope release shuttle',
        'Apollo command and service module lunar orbit',
        'Apollo lunar module ascent stage',
        'Apollo lunar module on the Moon',
        'Apollo 9 lunar module Spider',
        'Apollo 17 lunar roving vehicle',
        'Apollo-Soyuz spacecraft',
        'Skylab in orbit',
        'Gemini 7 rendezvous',
        'Gemini Agena docking',
        'Orion spacecraft Moon Artemis I',
        'Orion spacecraft Earth Artemis I',
        'Orion Artemis II Moon',
        'Crew Dragon approaches station',
        'Crew Dragon Endeavour docked',
        'cargo Dragon approaches station',
        'Soyuz spacecraft approaches station',
        'Soyuz docked Earth',
        'Progress spacecraft departs',
        'Cygnus spacecraft Canadarm2',
        'Starliner approaches station',
        'HTV cargo craft station',
        'Dream Chaser',
        'space shuttle launch',
        'Saturn V launch Apollo',
        'Space Launch System Artemis I launch',
        'Space Launch System launch pad Moon',
        'Falcon 9 Crew Dragon launch',
        'Falcon Heavy launch',
        'Atlas V launch',
        'space shuttle night launch',
        'space shuttle landing',
        'shuttle carrier aircraft',
        'Mir space station shuttle',
        'space shuttle external tank separation',
        'SpaceX Dragon resupply ship approaches International Space Station',
        'SpaceX Dragon Freedom crew ship docked',
        'SpaceX Dragon Endurance approaches',
        'SpaceX Dragon Endeavour crew ship pictured',
        'Dragon cargo spacecraft pictured above Earth',
        'Cygnus space freighter approaches',
        'Cygnus cymbal-shaped solar arrays',
        'Soyuz MS crew ship pictured docked',
        'Progress resupply ship pictured approaching',
        'Boeing Starliner spacecraft pictured docked',
        'Nauka multipurpose laboratory module approaches',
        'crew ship pictured from window orbital sunrise',
    ], []),
    "iss": ("International Space Station", [
        'International Space Station flyaround',
        'International Space Station from space shuttle',
        'International Space Station from Crew Dragon',
        'International Space Station from Soyuz',
        'International Space Station backdropped Earth',
        'International Space Station solar arrays Earth',
        'International Space Station cupola Earth',
        'International Space Station Canadarm2 Earth',
        'International Space Station truss',
        'International Space Station Kibo exterior',
        'International Space Station night aurora solar array',
        'International Space Station sunrise solar arrays',
        'International Space Station Moon',
        'International Space Station transit Sun',
        'International Space Station transit Moon',
        'space station after undocking',
        'space station STS-135 flyaround',
        'space station STS-132',
        'space station STS-119',
        'space station STS-130 cupola',
        'space station Expedition 56 Soyuz flyaround',
        'space station Crew-2 flyaround',
        'space station roll out solar arrays',
        'space station Milky Way',
        'space station docked spacecraft Earth',
        'space station Earth horizon exterior',
        'space station radiators',
        'space station Destiny laboratory exterior',
        'space station airlock exterior',
        'space station Dextre',
        'cupola window view',
        'space station robotic arm city lights',
        'space station over clouds',
        'space station ocean exterior',
        'space station Tranquility',
        'space station Harmony node exterior',
        'space station Columbus module exterior',
        'space station Zvezda exterior',
        'space station starboard truss',
        'space station port truss',
        'International Space Station pictured from SpaceX Crew Dragon Endeavour fly around',
        'station pictured from the SpaceX Dragon Freedom',
        'station solar arrays orbital sunset',
        'Expedition cupola seven windows',
        'Canadarm2 robotic arm pictured above Earth',
        'station main solar arrays pictured aurora',
    ], []),
    "spacewalks": ("Astronauts & spacewalks", [
        'spacewalk',
        'spacewalk Earth background',
        'spacewalk Earth limb',
        'spacewalk solar array',
        'spacewalk selfie',
        'spacewalk helmet visor reflection',
        'spacewalk foot restraint Canadarm2',
        'spacewalk robotic arm astronaut',
        'spacewalk truss',
        'spacewalk Hubble servicing',
        'Hubble servicing mission astronaut',
        'Bruce McCandless Manned Maneuvering Unit',
        'Manned Maneuvering Unit untethered',
        'SAFER spacewalk untethered',
        'Ed White spacewalk Gemini 4',
        'Gemini 12 Aldrin spacewalk',
        'Apollo 9 Schweickart EVA',
        'Skylab spacewalk',
        'STS-41B EVA',
        'STS-51A satellite retrieval',
        'STS-49 Intelsat spacewalk',
        'STS-61 EVA Hubble',
        'STS-125 spacewalk',
        'STS-116 spacewalk',
        'STS-118 spacewalk',
        'STS-120 solar array repair',
        'STS-134 spacewalk',
        'STS-135 spacewalk',
        'extravehicular activity Expedition',
        'spacewalk Alpha Magnetic Spectrometer',
        'spacewalk roll out solar array installation',
        'spacewalk battery upgrade',
        'spacewalk Quest airlock exterior',
        'all-woman spacewalk',
        'spacewalk sunrise',
        'spacewalk night',
        'spacewalk Kibo',
        'spacewalk Columbus',
        'astronaut Apollo lunar surface EVA',
        'Apollo 17 astronaut lunar surface',
        'Apollo 16 astronaut lunar surface',
        'Apollo 15 astronaut lunar rover',
        'Apollo 11 Aldrin lunar surface',
        'Apollo 12 astronaut lunar surface',
        'NASA spacewalkers thumbs up',
        'spacewalker pictured during spacewalk to install',
        'astronaut pictured tethered to the International Space Station spacewalk',
        'spacewalkers work on the Starboard truss',
        'spacewalker rides Canadarm2 robotic arm',
        'Expedition 63 spacewalk',
        'Expedition 65 spacewalk',
        'Expedition 66 spacewalk',
        'Expedition 68 spacewalk',
        'Expedition 69 spacewalk',
        'Expedition 70 spacewalk',
        'Expedition 72 spacewalk',
    ], []),
    "flags": ("The flag in space", [
        'Apollo 11 flag',
        'Apollo 11 Aldrin flag',
        'Apollo 12 flag',
        'Apollo 14 flag',
        'Apollo 15 flag salute',
        'Apollo 16 flag salute',
        'Apollo 17 flag',
        'Apollo 17 flag Earth',
        'flag on the Moon',
        'United States flag lunar surface',
        'American flag lunar module',
        'American flag International Space Station',
        'American flag cupola',
        'American flag spacewalk',
        'United States flag spacewalk',
        'flag spacesuit Earth',
        'American flag space shuttle orbit',
        'space shuttle payload bay flag',
        'flag Earth window station',
        'flag Crew Dragon',
        'flag Orion spacecraft',
        'STS-135 flag station',
        'flag floats station',
        'stars and stripes space',
        'Old Glory space',
        'flag space shuttle launch',
        'flag Saturn V',
        'flag Artemis I launch',
        'flag launch pad rocket',
        'flag Moon Earth',
        'American Flag',
        'flag cupola',
        'U.S. flag in Cupola window',
        'American flag floating Cupola',
        'United States flag floats window',
        'flag left by STS-135',
        'Fourth of July station flag',
        'flag Apollo 15 Irwin salutes',
        'flag Apollo 16 Young salutes',
        'flag Apollo 17 Schmitt Earth',
        'flag Apollo 17 Cernan',
        'deployed United States flag lunar surface',
        'flag lunar module Apollo 14',
        'flag Starliner window',
        'flag space shuttle payload bay Earth',
    ], []),
    "launches": ("Rockets & launches", [
        'Artemis II launch pad sunset',
        'Artemis II liftoff Pad 39B',
        'Artemis I night launch Pad 39B',
        'Space Launch System rollout launch pad',
        'Falcon Heavy liftoff Kennedy Space Center',
        'Falcon Heavy night launch',
        'Falcon 9 night launch streak',
        'Falcon 9 Crew Dragon Pad 39A night',
        'Firefly Blue Ghost night launch',
        'Space Shuttle Endeavour liftoff',
        'Space Shuttle Atlantis liftoff',
        'Space Shuttle Discovery launch',
        'Saturn V Apollo liftoff',
        'Atlas V night launch',
    ], []),
}

# Human spaceflight: spacecraft, the station, people outside. These keep
# hardware and astronauts and only reject ground events and art. `require`
# is a word the title, keywords or description must contain.
HUMAN_SPACEFLIGHT: dict[str, list[str]] = {
    "spacecraft": [],
    "iss": ["station"],
    "spacewalks": ["spacewalk", "spacewalks", "spacewalker", "eva", "extravehicular", "lunar surface", "maneuvering unit"],
    "flags": ["flag", "flags"],
    "launches": ["launch", "liftoff", "rocket", "sls", "artemis", "falcon", "shuttle", "saturn", "pad"],
}
# Images curated by id (including classic Apollo/Gemini/Shuttle/MMU scans whose
# /search results omit width/height): always proposed, ahead of the searches.
PINNED: dict[str, list[str]] = {
    "spacecraft": [
        "iss067e188939",
        "as11-44-6634", "as11-44-6581", "as17-145-22254", "as09-20-3064",
        "sl4-143-4706", "sts061-93-031", "s31-76-039", "sts064-90-031",
        "art001e002132", "art001e000672", "art001e000667",
        "iss072e369825", "iss074e0000129", "iss071e414590_stk", "iss072e709711",
    ],
    "iss": [
        "iss071e264174", "iss071e418742", "iss072e010164", "iss072e188529",
        "iss072e843309", "iss073e0035898", "iss073e0384743", "iss074e0037338",
        "iss074e0319988",
    ],
    "spacewalks": [
        "iss063e053998",
        "as11-40-5903", "s84-27017", "S84-27031", "s65-30431",
        "sts061-65-015", "as12-49-7278", "as15-86-11603", "as17-140-21497",
        "iss073e0988184", "iss073e0988292", "iss072e575553", "iss072e595522",
        "iss073e0010607", "iss071e581520", "iss071e581260_alt", "iss061e066267",
    ],
    "flags": [
        "iss068e056648", "iss068e061306", "iss061e027847", "iss065e155985",
        "iss045e105414", "iss044e000292", "iss059e021014", "as11-40-5874",
        "as16-113-18342", "as14-66-9233",
        "AS17-134-20384", "as17-134-20466", "as15-88-11866", "as15-88-11863",
        "as16-113-18339", "as11-40-5875", "as14-66-09325", "as14-66-09277",
        "iss044e000305", "s08-49-1722", "iss072e518423", "s65-30433",
        "KSC-20180206-PH_FWM02_0166", "KSC-20200917-PH-JBS01_0015",
    ],
    "launches": [
        "Artemis II at the pad anamorphic 01282026_3",
        "KSC-20250115-PH-CSH01_0001", "KSC-20250115-PH-FMX01_0004",
        "KSC-20250226-PH-CSH01_0002", "NHQ202210010006",
        "SLS_MAF_20260401_ArtemisII-Launch-epb_003",
        "SLS_MAF_20260401_ArtemisIILaunch_07",
        "KSC-04012026-Artemis II_Launch-1",
        "Artemis II at the pad sunset 01282026_14",
        "STS100-S-008", "KSC-20221116-PH-ILW01_0023",
        "SLS-4201_KSC SLS Roll Out Beauty Shot Photo_8 NOT CROPPED",
        "KSC-20190625-PH_CSH01_0010", "KSC-20180206-PH_FWM02_0166",
        "sts071-s-003", "sts068-s-037",
    ],
}
HUMAN_EXCLUDE_TERMS = [
    "portrait", "ceremony", "visit", "visits", "briefing", "press", "conference", "administrator", "employee",
    "training", "neutral buoyancy", "mission control", "workers", "award", "interview", "clean room", "test stand",
    "mockup", "artist's concept", "artist concept", "illustration", "rendering", "infographic", "chart", "diagram",
    "animation", "simulator", "museum", "exhibit", "replica", "model", "students", "school",
]
HUMAN_EXCLUDE_RES = [(t, re.compile(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])")) for t in HUMAN_EXCLUDE_TERMS]
HUMAN_TITLE_ONLY_TERMS = [
    "festival", "patch", "group photo", "update", "map", "airventure", "mission patch", "concept", "concepts",
    "event", "celebration", "creative photography", "annotated", "labeled", "crew portrait", "official portrait",
]
HUMAN_TITLE_ONLY_RES = [(t, re.compile(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])")) for t in HUMAN_TITLE_ONLY_TERMS]


def human_excluded_by(item: dict, require: list[str]) -> str | None:
    text = item["filter_text"].lower().replace("\u2019", "'")
    for t, rx in HUMAN_EXCLUDE_RES:
        if rx.search(text):
            return t
    title = item["title"].lower()
    for t, rx in HUMAN_TITLE_ONLY_RES:
        if rx.search(title):
            return t
    full = f"{text} {item['description'].lower()}"
    if require and not any(re.search(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])", full) for t in require):
        return "(not about " + require[0] + ")"
    return None


CAPTION_LEAD = re.compile(r"^.*?(?:-{2,}|\u2014|\u2013)\s*")
CAPTION_ID = re.compile(r"^\(?[A-Za-z]{1,5}[-_ ]?\d[\w-]*\)?\s*(?:\([^)]*\))?\s*")


def title_from_caption(description: str) -> str | None:
    """A title for an image whose own title is only its id: the first
    sentence of its caption, without the id and date it opens with."""
    text = " ".join(description.split())
    head = text[:160]
    if "---" in head or "\u2014" in head or " -- " in head:
        text = CAPTION_LEAD.sub("", text, count=1)
    text = CAPTION_ID.sub("", text, count=1).strip()
    m = re.search(r"(?<=[a-z0-9\)])[.;](?:\s|$)", text)
    first = (text[: m.start()] if m else text).strip()
    if len(first) < 12:
        return None
    first = first.rstrip(".")
    if len(first) > 90:
        first = first[:89].rsplit(" ", 1)[0].rstrip(",;:") + "\u2026"
    return first[0].upper() + first[1:]


# Scenery categories: natural scenery only. Reject people, hardware, events,
# art. (The human-spaceflight categories above have their own, looser rules.)
EXCLUDE_TERMS = [
    "astronaut", "cosmonaut", "crew", "crewmember", "portrait", "ceremony", "visit", "visits", "briefing",
    "press", "conference", "administrator", "engineer", "technician", "employee", "team", "training",
    "spacesuit", "suit", "mission control", "workers", "award", "interview", "rollout", "launch", "liftoff",
    "rocket", "spacecraft assembly", "clean room", "test stand", "mockup", "artist's concept", "illustration",
    "rendering", "infographic", "chart", "diagram",
]
EXCLUDE_RES = [(t, re.compile(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])")) for t in EXCLUDE_TERMS]


TITLE_ONLY_TERMS = [
    "festival", "patch", "group photo", "update", "map", "traverse", "testing", "airventure", "mirror",
    "deployment", "tomatoes", "cuberover", "mission patch", "assembly", "installation",
    "concept", "concepts", "illustration", "lander", "event", "celebration", "prelaunch", "creative photography",
]
TITLE_ONLY_RES = [(t, re.compile(r"(?<![a-z])" + re.escape(t) + r"(?![a-z])")) for t in TITLE_ONLY_TERMS]
ISS_ID = re.compile(r"^iss\d+e\d+$", re.I)


def title_excluded_by(title: str) -> str | None:
    title = title.lower()
    for t, rx in TITLE_ONLY_RES:
        if rx.search(title):
            return t
    return None


def excluded_by(text: str) -> str | None:
    text = text.lower().replace("\u2019", "'")
    for t, rx in EXCLUDE_RES:
        if rx.search(text):
            return t
    return None


TARGETS = [(5120, 1440), (2560, 1440), (3024, 1964)]
MIN_LONG_SIDE = 3000
# The minimum screen every image must fill without enlarging: a 16-inch
# MacBook Pro (3456×2234; the 14-inch is 3024×1964). Shape is judged per
# screen by the app, so wide panoramas stay for ultrawide monitors.
BASELINE = (3456, 2234)


def big_enough(w: int, h: int) -> bool:
    return max(BASELINE[0] / w, BASELINE[1] / h) <= 1.02
MIN_SCORE = 60.0
PER_CATEGORY = 30
PAGES = 4
# Reject originals that are heavily compressed: bytes per pixel of the ~orig file.
MIN_BYTES_PER_PIXEL = 0.2
# Size-check this many accepted candidates per category (review pool >= PER_CATEGORY).
POOL = 45


def upscale_factor(u: float) -> float:
    if u <= 1.0:
        return 1.0
    if u <= 2.0:
        return 1.0 - 0.6 * (u - 1.0)
    if u <= 4.0:
        return 0.4 * (4.0 - u) / 2.0
    return 0.0


def score(w: int, h: int, tw: int, th: int) -> float:
    ar = (w / h) / (tw / th)
    c = min(ar, 1.0 / ar)
    u_fill = max(tw / w, th / h)
    u_fit = min(tw / w, th / h)
    s_fill = 100.0 * upscale_factor(u_fill) * (0.35 + 0.65 * c)
    s_fit = 100.0 * upscale_factor(u_fit) * (0.50 + 0.50 * c)
    return max(s_fill, s_fit)


MAX_TEXT_BYTES = 16 * 1024 * 1024
MAX_REDIRECTS = 10
MAX_ID_LEN = 200
MAX_TEXT_LEN = 300
DOT_SEGMENTS = {".", "..", "%2e", "%2e%2e", ".%2e", "%2e."}


def clean_field(value: str, max_len: int = MAX_TEXT_LEN) -> str:
    """Strip C0/C1/bidi control characters, collapse whitespace, and cap length."""
    cleaned = "".join(
        " " if ch in "\r\n\t" else ch
        for ch in value
        if ch in "\r\n\t" or unicodedata.category(ch) not in ("Cc", "Cf")
    )
    return " ".join(cleaned.split())[:max_len]


def valid_nasa_id(nasa_id: object) -> bool:
    """Return True if `nasa_id` is a safe single-segment NASA Image Library id."""
    if not isinstance(nasa_id, str):
        return False
    if not nasa_id or len(nasa_id) > MAX_ID_LEN or nasa_id.lower() in DOT_SEGMENTS:
        return False
    for ch in nasa_id:
        if ch in "/\\?#" or unicodedata.category(ch) in ("Cc", "Cf"):
            return False
    return True


def safe_nasa_url(url: object) -> str | None:
    """Validate and normalize a NASA HTTPS URL (upgrading plain http://)."""
    if not isinstance(url, str):
        return None
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in url):
        return None
    s = url.strip()
    if not s:
        return None
    s = re.sub(r"(?i)^http://", "https://", s)
    try:
        p = urllib.parse.urlparse(s)
    except ValueError:
        return None
    host = p.hostname
    if (
        p.scheme != "https"
        or p.username is not None
        or p.password is not None
        or not host
        or not (host == "nasa.gov" or host.endswith(".nasa.gov"))
    ):
        return None
    try:
        port = p.port
    except ValueError:
        return None
    if port not in (None, 443):
        return None
    netloc = host if port is None else f"{host}:{port}"
    path = urllib.parse.quote(p.path, safe="/:@!$&'()*+,;=~-%")
    rebuilt = urllib.parse.urlunparse(("https", netloc, path, p.params, p.query, ""))
    check = urllib.parse.urlparse(rebuilt)
    if (
        check.scheme != "https"
        or check.username is not None
        or check.password is not None
        or check.hostname != host
    ):
        return None
    return rebuilt


class _SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    max_redirections = MAX_REDIRECTS

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        safe = safe_nasa_url(resolved)
        if not safe:
            raise urllib.error.URLError(f"redirect to untrusted host: {resolved}")
        return super().redirect_request(req, fp, code, msg, headers, safe)


def _build_opener() -> urllib.request.OpenerDirector:
    """HTTPS-only opener with strict NASA redirect allowlist (no file/ftp/data/http)."""
    opener = urllib.request.OpenerDirector()
    for handler in (
        urllib.request.ProxyHandler(),
        urllib.request.UnknownHandler(),
        urllib.request.HTTPSHandler(),
        _SafeRedirectHandler(),
        urllib.request.HTTPErrorProcessor(),
        urllib.request.HTTPDefaultErrorHandler(),
    ):
        opener.add_handler(handler)
    return opener


_OPENER = _build_opener()


def get(url: str) -> dict:
    safe = safe_nasa_url(url)
    if not safe:
        raise ValueError(f"refused untrusted URL: {url}")
    req = urllib.request.Request(safe, headers={"User-Agent": UA})
    for attempt in range(3):
        try:
            with _OPENER.open(req, timeout=30) as r:
                raw = r.read(MAX_TEXT_BYTES + 1)
                if len(raw) > MAX_TEXT_BYTES:
                    raise ValueError(f"response too large: {safe}")
                return json.loads(raw)
        except urllib.error.HTTPError as e:
            if e.code in (400, 404):
                # 400: the 10,000-result cap; 404: a page past the end.
                return {"reason": f"HTTP {e.code}"}
            if e.code < 500 or attempt == 2:
                raise
        except (urllib.error.URLError, TimeoutError):
            if attempt == 2:
                raise
        time.sleep(1.5 * (attempt + 1))
    raise RuntimeError("unreachable")


def head_size(url: str) -> int | None:
    """Content-Length of `url` via HEAD (NASA HTTPS only), or None."""
    safe = safe_nasa_url(url)
    if not safe:
        return None
    req = urllib.request.Request(safe, method="HEAD", headers={"User-Agent": UA})
    for attempt in range(3):
        try:
            with _OPENER.open(req, timeout=30) as r:
                n = r.headers.get("Content-Length")
                return int(n) if n and n.isdigit() else None
        except urllib.error.HTTPError as e:
            if e.code < 500 or attempt == 2:
                return None
        except (urllib.error.URLError, TimeoutError):
            if attempt == 2:
                return None
        except ValueError:
            return None
        time.sleep(1.5 * (attempt + 1))
    return None


def credit_of(d: dict) -> str:
    for key in ("photographer", "secondary_creator"):
        v = clean_field(d.get(key) or "")
        if v:
            return v
    center = clean_field(d.get("center") or "")
    return f"NASA/{center}" if center else "NASA"


def has_own_licence(credit: str) -> bool:
    """Creative Commons or (c) credits: those rights stay with the holder."""
    c = credit.lower()
    return any(t in c for t in ("\u00a9", "(c)", "copyright", "cc by", "creative commons"))


def rights_of(credit: str) -> str:
    c = credit.strip()
    nasa_only = c.lower() == "nasa" or (
        (c.startswith("NASA/") or c.startswith("NASA /")) and "," not in c and ";" not in c and " and " not in c
    )
    return "nasa_public_domain" if nasa_only else "third_party"


def _jpeg_dims(url: str) -> tuple[int, int] | None:
    """Read width/height from a JPEG header using a small range request."""
    safe = safe_nasa_url(url)
    if not safe:
        return None
    req = urllib.request.Request(safe, headers={"User-Agent": UA, "Range": "bytes=0-131071"})
    try:
        with _OPENER.open(req, timeout=20) as r:
            buf = r.read(131072)
    except Exception:
        return None
    if len(buf) < 4 or buf[:2] != b"\xff\xd8":
        return None
    i = 2
    while i + 9 < len(buf):
        if buf[i] != 0xFF:
            i += 1
            continue
        while i < len(buf) and buf[i] == 0xFF:
            i += 1
        if i >= len(buf):
            break
        marker = buf[i]
        i += 1
        if marker in (0xD8, 0xD9, 0x01) or 0xD0 <= marker <= 0xD7:
            continue
        if i + 2 > len(buf):
            break
        seg_len = int.from_bytes(buf[i : i + 2], "big")
        if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF):
            if i + 7 <= len(buf):
                h = int.from_bytes(buf[i + 3 : i + 5], "big")
                w = int.from_bytes(buf[i + 5 : i + 7], "big")
                if w > 0 and h > 0:
                    return (w, h)
            break
        i += seg_len
    return None


def lookup_asset_and_dims(nasa_id: str, delay: float) -> tuple[str | None, int | None, int | None]:
    """Fallback for classic NASA scans whose /search entry omits width/height."""
    if not valid_nasa_id(nasa_id):
        return None, None, None
    enc = urllib.parse.quote(nasa_id, safe="")
    assets = get(f"{API}/asset/{enc}")
    time.sleep(delay)
    urls = [u.get("href", "") for u in assets.get("collection", {}).get("items", [])]
    orig = None
    for suffix in ("~orig", "~large"):
        for u in urls:
            safe = safe_nasa_url(u)
            if not safe:
                continue
            p = urllib.parse.urlparse(safe).path.lower()
            stem = p.rsplit(".", 1)[0] if "." in p else p
            if stem.endswith(suffix) and not p.endswith(".json"):
                orig = safe
                break
        if orig:
            break
    meta_ptr = get(f"{API}/metadata/{enc}")
    time.sleep(delay)
    w = h = None
    loc = safe_nasa_url(meta_ptr.get("location"))
    if loc:
        try:
            meta = get(loc)
            time.sleep(delay)
            w = meta.get("File:ImageWidth")
            h = meta.get("File:ImageHeight")
            if (not w or not h) and isinstance(meta.get("Composite:ImageSize"), str):
                parts = re.split(r"[x ]+", meta["Composite:ImageSize"].strip())
                if len(parts) >= 2 and parts[0].isdigit() and parts[1].isdigit():
                    w, h = int(parts[0]), int(parts[1])
            elif w and h:
                w, h = int(w), int(h)
        except Exception:
            w = h = None
    if (not w or not h) and orig:
        dims = _jpeg_dims(orig)
        if dims:
            w, h = dims
    return orig, w, h


def items_from(resp: dict, *, probe_missing: bool = False, delay: float = 0.0) -> list[dict]:
    out = []
    for it in resp.get("collection", {}).get("items", []):
        if not it.get("data"):
            continue
        d = it["data"][0]
        nasa_id = d.get("nasa_id")
        if not valid_nasa_id(nasa_id):
            continue
        orig = next((l for l in it.get("links", []) if l.get("rel") == "canonical"), None)
        thumb = next((l for l in it.get("links", []) if l.get("rel") == "preview"), None)
        if d.get("media_type", "image") != "image":
            continue
        orig_href = safe_nasa_url(orig.get("href")) if orig else None
        w = int(orig["width"]) if orig and orig.get("width") else None
        h = int(orig["height"]) if orig and orig.get("height") else None
        if (not orig_href or not w or not h) and probe_missing:
            fb_orig, fb_w, fb_h = lookup_asset_and_dims(nasa_id, delay)
            orig_href = orig_href or fb_orig
            w = w or fb_w
            h = h or fb_h
        if not orig_href or not w or not h:
            continue
        credit = credit_of(d)
        if has_own_licence(credit):
            continue
        title = clean_field(d.get("title") or "")
        thumb_href = safe_nasa_url(thumb.get("href")) if thumb else None
        out.append(
            {
                "nasa_id": nasa_id,
                "title": title,
                "credit": credit,
                "width": w,
                "height": h,
                "rights": rights_of(credit),
                "orig": orig_href,
                "filter_text": " ".join([title, " ".join(d.get("keywords") or [])]),
                "description": d.get("description") or "",
                "aurora": "aurora" in " ".join([d.get("description") or "", " ".join(d.get("keywords") or [])]).lower(),
                "thumb": thumb_href,
                "score": round(min(score(w, h, tw, th) for tw, th in TARGETS), 1),
            }
        )
    return out


REJECTED: dict[str, int] = {}
ID_TITLE = re.compile(r"^[A-Z]{2,5}[-_]?\d")
PHOTO_CATEGORIES = {"earth", "aurora_night"}
PER_QUERY = 2  # best results kept per seed query


def propose(delay: float, only: set[str] | None = None) -> dict[str, list[dict]]:
    proposed: dict[str, list[dict]] = {}
    for cat_id, (name, queries, albums) in CATEGORIES.items():
        if only is not None and cat_id not in only:
            continue
        human = HUMAN_SPACEFLIGHT.get(cat_id)
        min_bpp = 0.2 if cat_id in PHOTO_CATEGORIES else 0.05
        kept: list[dict] = []
        taken: set[str] = set()
        prefix_count: dict[str, int] = {}
        filtered: dict[str, int] = {}
        rejected = deduped = 0
        searches = [({"nasa_id": i}, True) for i in PINNED.get(cat_id, [])]
        searches += [({"q": q, "media_type": "image", "page": 1, "page_size": 40}, False) for q in queries]
        for params, pinned in searches:
            resp = get(f"{API}/search?{urllib.parse.urlencode(params)}")
            time.sleep(delay)
            if "reason" in resp:
                continue
            got = 0
            for item in items_from(resp, probe_missing=pinned, delay=delay):
                if got >= PER_QUERY:
                    break
                if item["nasa_id"] in taken:
                    continue
                if pinned:
                    item["pinned"] = True
                elif not big_enough(item["width"], item["height"]) or item["score"] < MIN_SCORE:
                    continue
                if human is not None:
                    hit = human_excluded_by(item, human)
                else:
                    hit = excluded_by(item["filter_text"]) or title_excluded_by(item["title"])
                if hit and not pinned:
                    filtered[hit] = filtered.get(hit, 0) + 1
                    continue
                renamed = False
                if ISS_ID.match(item["title"]):
                    if cat_id == "earth":
                        item["title"], renamed = "Earth from the International Space Station", True
                    elif cat_id == "aurora_night":
                        item["title"], renamed = (
                            "Aurora from the International Space Station"
                            if item["aurora"]
                            else "Earth at night from the International Space Station"
                        ), True
                if human is not None and (ISS_ID.match(item["title"]) or ID_TITLE.match(item["title"])):
                    caption = title_from_caption(item["description"])
                    if caption:
                        item["title"] = clean_field(caption)
                if not renamed and ID_TITLE.match(item["title"]):
                    filtered["(id-like title)"] = filtered.get("(id-like title)", 0) + 1
                    continue
                if not renamed:
                    key = item["title"][:40].lower()
                    if prefix_count.get(key, 0) >= 2:
                        deduped += 1
                        continue
                n = head_size(item["orig"]) if item.get("orig") else None
                time.sleep(delay)
                if n is None or (not pinned and n / (item["width"] * item["height"]) < min_bpp):
                    rejected += 1
                    continue
                item["bytes"] = n
                item.pop("filter_text", None)
                item.pop("aurora", None)
                item.pop("description", None)
                taken.add(item["nasa_id"])
                if not renamed:
                    key = item["title"][:40].lower()
                    prefix_count[key] = prefix_count.get(key, 0) + 1
                kept.append(item)
                got += 1
        kept.sort(key=lambda i: (not i.pop("pinned", False), -i["score"], i["nasa_id"]))
        proposed[cat_id] = kept
        REJECTED[cat_id] = rejected
        print(f"  {cat_id} content-filter rejections: {dict(sorted(filtered.items(), key=lambda kv: -kv[1]))}", file=sys.stderr)
        print(f"{cat_id:18} {len(kept)} kept, {rejected} rejected (compression/HEAD), {deduped} deduped", file=sys.stderr)
    return proposed



def write_review(proposed: dict[str, list[dict]]) -> None:
    parts = ["<!doctype html><meta charset=utf-8><title>Catalogue review</title>",
             "<style>body{font:14px system-ui;background:#111;color:#ddd}figure{display:inline-block;width:260px;margin:6px;vertical-align:top}"
             "img{width:260px;height:146px;object-fit:cover;background:#222}figcaption{font-size:12px;overflow-wrap:anywhere}</style>"]
    for cat_id, items in proposed.items():
        parts.append(f"<h2>{html.escape(CATEGORIES[cat_id][0])} ({len(items)})</h2>")
        for i in items:
            thumb = safe_nasa_url(i.get("thumb")) or ""
            parts.append(
                f"<figure><img loading=lazy src='{html.escape(thumb, quote=True)}'>"
                f"<figcaption><b>{html.escape(i['nasa_id'])}</b> · {i['width']}×{i['height']} · score {i['score']}"
                f"<br>{html.escape(i['title'])}<br><i>{html.escape(i['credit'])}</i> · {html.escape(str(i['rights']))}</figcaption></figure>"
            )
    (HERE / "review.html").write_text("\n".join(parts))


def build(proposed: dict[str, list[dict]], accepted: set[str] | None, version: int) -> dict:
    cats = []
    for cat_id, items in proposed.items():
        keep = [i for i in items if accepted is None or i["nasa_id"] in accepted][:PER_CATEGORY]
        cats.append(
            {
                "id": cat_id,
                "name": CATEGORIES[cat_id][0],
                "items": [{k: i[k] for k in ("nasa_id", "title", "credit", "width", "height", "rights", "bytes") if k in i} for i in keep],
            }
        )
    return {"schema": 1, "version": version, "generated": dt.date.today().isoformat(), "categories": cats}


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--delay", type=float, default=0.4, help="seconds between requests")
    ap.add_argument("--accept-all", action="store_true", help="write catalogue.json without review")
    ap.add_argument("--merge", type=Path, help="decisions.json: {\"accept\": [nasa_id, ...], "
                    "\"titles\": {nasa_id: better title, ...}} (titles optional)")
    ap.add_argument("--only", help="comma-separated category ids: propose just these, and on --merge or "
                    "--accept-all add or replace just these in catalogue.json, leaving the rest as they are")
    args = ap.parse_args()

    current = HERE / "catalogue.json"
    version = (json.loads(current.read_text())["version"] + 1) if current.exists() else 1

    only = {c.strip() for c in args.only.split(",") if c.strip()} if args.only else None
    if only and (unknown := only - set(CATEGORIES)):
        sys.exit(f"unknown categories: {', '.join(sorted(unknown))}")

    def write(proposed: dict[str, list[dict]], accepted: set[str] | None) -> None:
        new = build(proposed, accepted, version)
        if only:
            # Keep every other category exactly as published.
            cats = [c for c in json.loads(current.read_text())["categories"] if c["id"] not in only]
            new["categories"] = cats + [c for c in new["categories"] if c["id"] in only]
        # Same layout as the published file, so the diff shows only what changed.
        current.write_text(json.dumps(new, indent=2, ensure_ascii=False) + "\n")

    if args.merge:
        proposed = json.loads((HERE / "proposed.json").read_text())
        decisions = json.loads(args.merge.read_text())
        titles = decisions.get("titles", {})
        for items in proposed.values():
            for i in items:
                i["title"] = titles.get(i["nasa_id"], i["title"])
        write(proposed, set(decisions["accept"]))
        print(f"wrote catalogue.json v{version}; now run: just sign-catalogue", file=sys.stderr)
        return

    proposed = propose(args.delay, only)
    (HERE / "proposed.json").write_text(json.dumps(proposed, indent=1) + "\n")
    write_review(proposed)
    print("wrote proposed.json and review.html", file=sys.stderr)
    if args.accept_all:
        write(proposed, None)
        print(f"wrote catalogue.json v{version} (unreviewed); now run: just sign-catalogue", file=sys.stderr)


if __name__ == "__main__":
    main()
