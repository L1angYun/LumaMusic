// Hand-labeled synthetic metadata. All names and file locators are fictional.
// Positive labels are one-based catalog numbers. "-" means no local recording,
// "?" means that the export cannot distinguish between multiple recordings.
// Each source row is independent, including repeated selections near the end.
// Run with cargo test -p luma-core matching_corpus -- --nocapture

use crate::{
    library::{QqSong, Track},
    qq::{match_rows, parse_export_bytes},
};

// row | expected | title | artists | album | seconds
// The first 60 requests cover 20 families of three competing recordings each.
// Labels are kept out of both the playlist parser and the matching algorithm.
const REQUESTS: &str = r#"
01|03|城墙电台（南站 LIVE）|雾港计划|南站夜场|247
02|02|城墙电台|雾港计划|海风编号|219
03|01|城墙电台 (北站 Live)|雾港计划|北站夜场|245
04|06|NEON PARCEL|Sidecar Lamps|Postal Blue|209
05|05|Neon Parcel (Live at Pier 9)|Sidecar Lamps|Late Post|232
06|-|Neon Parcel (Live at Pier 3)|Sidecar Lamps|Late Post|232
07|09|风速罐头|云梯三人组|玻璃晴雨表|183
08|07|风速罐头（伴奏）|云梯三人组|玻璃晴雨表|183
09|08|风速罐头 (Instrumental)|云梯三人组|风向合辑|181
10|11|院里有潮汐 (翻唱)|可颂偏振片|路演笔记|237
11|12|院里有潮汐|雾港计划|另一扇窗|238
12|10|院里有潮汐|纸船博物馆|第二封邮戳|238
13|15|南纬五度|弧光二人组|一盏地球仪|192
14|13|南纬五度|瓷盘乐社、弧光二人组|一盏地球仪|192
15|14|南纬五度|瓷盘乐社|一盏地球仪|191
16|17|Plaster Moons (2024 Remaster)|Polar Sketchbook|Reprint|211
17|18|Plaster Moons|Polar Sketchbook|Ballast|210
18|16|Plaster Moons (2012 Remaster)|Polar Sketchbook|Reprint|211
19|21|手心温差|软木公园|手心温差 2014 重制版|195
20|19|手心温差|软木公园|手心温差 2021 重制版|195
21|20|手心温差|软木公园|手心温差|194
22|24|Sugar Tram (Crane Remix)|Cedar Ink|Line Two|207
23|22|Sugar Tram (North Loop Remix)|Cedar Ink|Line Two|207
24|23|Sugar Tram|Cedar Ink|Cardboard City|207
25|27|枝头秒表|机械菠萝|不同房间|205
26|26|枝头秒表 (不插电版)|机械菠萝|不同房间|224
27|25|枝头秒表 (Acoustic)|机械菠萝|不同房间|193
28|29|钴蓝回声 (Extended Mix)|玻璃线索|回声带|316
29|30|钴蓝回声|玻璃线索|回声带|238
30|-|钴蓝回声 (Club Mix)|玻璃线索|回声带|316
31|32|漂流书签|薄荷磁场|港口巡演·秋|273
32|31|漂流书签|薄荷磁场|港口巡演·春|272
33|?|漂流书签|薄荷磁场||272
34|36|深井里的云 (English Version)|微型气球|井口来信|201
35|35|深井里的云（粤语版）|微型气球|井口来信|201
36|34|深井里的云（国语版）|微型气球|井口来信|201
37|38|Skyline Ledger|Indigo Lanterns|Ledger Letters|201
38|37|Skyline Ledger|Tin Orchard / Indigo Lanterns|Ledger Letters|201
39|-|Skyline Ledger|松木石英|Ledger Letters|201
40|41|旧日胶片|透明插座|放映室|228
41|40|旧日胶片|透明插座|放映室|173
42|42|旧日胶片|透明插座|放映室|270
43|44|南行邮筒|橙子线圈|冬邮|183
44|?|南行邮筒|橙子线圈||183
45|45|南行邮筒 (合唱版)|橙子线圈 & 软木公园|夏邮|184
46|48|纸屑降落伞（钢琴版）|三角路牌|窗边琴谱|185
47|47|纸屑降落伞|三角路牌|正片|185
48|46|纸屑降落伞 (Demo)|三角路牌|试音本|135
49|50|Late Lantern (Acoustic)|Fir Coil|Low Strings|195
50|49|Late Lantern (Karaoke)|Fir Coil|Off Mic|198
51|-|Late Lantern (Remaster)|Fir Coil|Off Mic|198
52|54|夜班栈桥 (Live)|水泥海鸥|2025 体育场现场|260
53|52|夜班栈桥 (Live)|水泥海鸥|2018 旧馆现场|259
54|?|夜班栈桥 (Live)|水泥海鸥||260
55|56|夏眠台历|灰蓝邮社|热岛|208
56|57|夏眠台历 (伴奏版)|灰蓝邮社|热岛|208
57|55|夏眠台历 (Cover 灰蓝邮社)|风琴地图|改编笔记|208
58|60|Pulse Archive|Alley Quartz|Pulse Archive|216
59|58|Pulse Archive (2020 Remastered)|Alley Quartz|Pulse Archive|216
60|59|Pulse Archive (2020 Live)|Alley Quartz|Pulse Archive|216
61|64|纸月球 7号|尘埃组合|发射日|209
62|61|木纹微光|刻度跑道|雨伞试验|213
63|65|午夜橙汁|折尺小队|西窗|175
64|62|Kettle Geometry|TIDAL KEYS|Blue Grid|178
65|63|栏杆边界|铁壳棉花|野营图集|224
66|69|异想钟摆|溪流口袋|拱门|192
67|66|旧城服务台|雾港计划|无声路牌|249
68|70|Arcade。沿线|风琴地图|刹车试验|206
69|67|Tram No. 8|Cedar Ink|Cardboard City|156
70|68|熄灯之后|日光隧道|旅店蓝图|203
71|74|铅笔列车|夏日游标|轨迹|160
72|71|花圃留声机|棉麻剧场|无名景区|182
73|75|Calendar in Ink|Tin Orchard|Shelf Notes|188
74|72|月光速记|灰蓝邮社||187
75|73|Quiet Latitude|Moss Relay|Polar Noon|225
76|79|天台样本|弧光二人组|悬浮球|184
77|76|临时雨棚|刻度跑道|雨伞试验|228
78|80|Cedar, Rain|Willow Terminal|Slow Mornings|202
79|77|水彩时刻表|尘埃组合|发射日|213
80|78|雪后放映厅|纸船博物馆|雨季预报|197
81|84|故障自拍机|风琴地图|刹车试验|217
82|81|再见，星期八|八角回声|日历背面|246
83|85|Loom & Lake|Velvet Coordinates|Home Loop|240
84|82|半格电|可颂偏振片|随身听|207
85|83|走廊里的钟|瓷盘乐社|一盏地球仪|225
86|89|透明节拍器|折尺小队|西窗|242
87|86|青雾档案|镜筒航线|不寄照片|237
88|90|发芽的地图|三角路牌|地心日记|231
89|87|跑道尽头|松木石英|深夜班|210
90|88|Relay / 雨线|灰蓝邮社|热岛|230
91|91|门后有风|橙子线圈|夏邮|213
92|03|城墙电台（南站 LIVE）|雾港计划|南站夜场|247
93|13|南纬五度|瓷盘乐社、弧光二人组|一盏地球仪|192
94|16|Plaster Moons (2012 Remaster)|Polar Sketchbook|Reprint|211
95|29|钴蓝回声 (Extended Mix)|玻璃线索|回声带|316
96|57|夏眠台历 (伴奏版)|灰蓝邮社|热岛|208
97|68|熄灯之后|日光隧道|旅店蓝图|203
98|-|未存档的桥洞|野外投影|无主信件|188
99|-|Subway Board (Live at Clock)|Shelf Radar|Downstairs|196
100|?|档案副本|离线标本馆|白盒|210
"#;

// catalog number | relative filename | tagged title | artists | album | seconds
// These are in-memory identifiers, not paths to files. The final two entries
// intentionally have identical tags. Some other files have stems for titles.
const CATALOG: &str = r#"
01|巡演/北站录音.flac|城墙电台 (北站 Live)|雾港计划|北站夜场|245
02|正片/04 城墙电台.flac|城墙电台|雾港计划|海风编号|219
03|巡演/南站录音.wav|城墙电台 (南站 Live)|雾港计划|南站夜场|247
04|Late Post/Pier 06.flac|Neon Parcel (Live at Pier 6)|Sidecar Lamps|Late Post|231
05|Late Post/Pier 09.flac|Neon Parcel (Live at Pier 9)|Sidecar Lamps|Late Post|232
06|Postal/02-Neon Parcel.mp3|Neon Parcel|Sidecar Lamps|Postal Blue|209
07|云梯/A 伴奏.flac|风速罐头 (伴奏)|云梯三人组|玻璃晴雨表|183
08|云梯/B 器乐.flac|风速罐头 (Instrumental)|云梯三人组|风向合辑|181
09|云梯/C 原唱.flac|风速罐头|云梯三人组|玻璃晴雨表|183
10|纸船/院里有潮汐.wav|院里有潮汐|纸船博物馆|第二封邮戳|238
11|可颂/院里有潮汐.mp3|院里有潮汐 (翻唱)|可颂偏振片|路演笔记|237
12|雾港/院里有潮汐.flac|院里有潮汐|雾港计划|另一扇窗|238
13|地球仪/01 合唱.flac|南纬五度|弧光二人组 / 瓷盘乐社|一盏地球仪|192
14|地球仪/02 瓷盘.wav|南纬五度|瓷盘乐社|一盏地球仪|191
15|地球仪/03 弧光.wav|南纬五度|弧光二人组|一盏地球仪|192
16|PS/Reprint12.flac|Plaster Moons (2012 Remaster)|Polar Sketchbook|Reprint|211
17|PS/Reprint24.flac|Plaster Moons (2024 Remaster)|Polar Sketchbook|Reprint|211
18|PS/Ballast.flac|Plaster Moons|Polar Sketchbook|Ballast|210
19|软木/2021.flac|手心温差|软木公园|手心温差 2021 重制版|195
20|软木/首版.flac|手心温差|软木公园|手心温差|194
21|软木/2014.flac|手心温差|软木公园|手心温差 2014 重制版|195
22|Cedar/North Loop.m4a|Sugar Tram (North Loop Remix)|Cedar Ink|Line Two|207
23|Cedar/Sugar Tram.flac|Sugar Tram|Cedar Ink|Cardboard City|207
24|Cedar/Crane.m4a|Sugar Tram (Crane Remix)|Cedar Ink|Line Two|207
25|菠萝/木吉他.flac|枝头秒表 (Acoustic)|机械菠萝|不同房间|193
26|菠萝/不插电.wav|枝头秒表 (不插电版)|机械菠萝|不同房间|224
27|菠萝/首版.flac|枝头秒表|机械菠萝|不同房间|205
28|回声带/01-radio.mp3|钴蓝回声 (Radio Edit)|玻璃线索|回声带|174
29|回声带/02-long.flac|钴蓝回声 (Extended Mix)|玻璃线索|回声带|316
30|回声带/03-original.flac|钴蓝回声|玻璃线索|回声带|238
31|薄荷/春.wav|漂流书签|薄荷磁场|港口巡演·春|272
32|薄荷/秋.wav|漂流书签|薄荷磁场|港口巡演·秋|272
33|薄荷/录音室.wav|漂流书签|薄荷磁场|漂流书签|220
34|气球/国语版.flac|深井里的云 (国语版)|微型气球|井口来信|201
35|气球/粤语版.flac|深井里的云 (粤语版)|微型气球|井口来信|201
36|气球/English.flac|深井里的云 (English Version)|微型气球|井口来信|201
37|Ledger/Duo.flac|Skyline Ledger|Indigo Lanterns & Tin Orchard|Ledger Letters|201
38|Ledger/Solo-I.flac|Skyline Ledger|Indigo Lanterns|Ledger Letters|201
39|Ledger/Solo-T.flac|Skyline Ledger|Tin Orchard|Ledger Letters|201
40|放映室/短片.wav|旧日胶片|透明插座|放映室|172
41|放映室/常规.wav|旧日胶片|透明插座|放映室|229
42|放映室/终幕.wav|旧日胶片|透明插座|放映室|270
43|橙子/夏邮.mp3|南行邮筒|橙子线圈|夏邮|183
44|橙子/冬邮.mp3|南行邮筒|橙子线圈|冬邮|183
45|橙子/合唱.mp3|南行邮筒 (合唱版)|橙子线圈 / 软木公园|夏邮|184
46|路牌/试音.wav|纸屑降落伞 (Demo)|三角路牌|试音本|135
47|路牌/正片.wav|纸屑降落伞|三角路牌|正片|185
48|路牌/钢琴.wav|纸屑降落伞 (钢琴版)|三角路牌|窗边琴谱|185
49|Fir Coil/Off Mic.flac|Late Lantern (Karaoke)|Fir Coil|Off Mic|198
50|Fir Coil/Low Strings.flac|Late Lantern (Acoustic)|Fir Coil|Low Strings|195
51|Fir Coil/Late Lantern.flac|Late Lantern|Fir Coil|Off Mic|198
52|海鸥/2018.wav|夜班栈桥 (Live)|水泥海鸥|2018 旧馆现场|259
53|海鸥/2024.wav|夜班栈桥 (Live)|水泥海鸥|2024 新馆现场|260
54|海鸥/2025.wav|夜班栈桥 (Live)|水泥海鸥|2025 体育场现场|260
55|风琴/夏眠台历.mp3|夏眠台历 (Cover 灰蓝邮社)|风琴地图|改编笔记|208
56|灰蓝/首版.flac|夏眠台历|灰蓝邮社|热岛|208
57|灰蓝/伴奏.flac|夏眠台历 (伴奏版)|灰蓝邮社|热岛|208
58|Pulse/2020-R.flac|Pulse Archive (2020 Remastered)|Alley Quartz|Pulse Archive|216
59|Pulse/2020-L.flac|Pulse Archive (2020 Live)|Alley Quartz|Pulse Archive|216
60|Pulse/Original.flac|Pulse Archive|Alley Quartz|Pulse Archive|216
61|雨伞/[01] 木纹微光.flac|木纹微光|刻度跑道|雨伞试验|213
62|Blue Grid/Tidal Keys - Kettle Geometry.wav|Kettle Geometry|Tidal Keys|Blue Grid|178
63|野营/铁壳棉花 - 栏杆边界.mp3|栏杆边界|铁壳棉花|野营图集|224
64|发射日/纸月球7号.flac|纸月球7号|尘埃组合|发射日|209
65|西窗/01-午夜橙汁.flac|午夜橙汁|折尺小队|西窗|175
66|无声路牌/3 旧城服务台.m4a|旧城服务台|雾港计划|无声路牌|249
67|City/08. Tram No. 8.flac|08. Tram No. 8|Cedar Ink|Cardboard City|156
68|旅店/熄灯之后 (1).mp3|熄灯之后|日光隧道|旅店蓝图|203
69|拱门/异想钟摆.wav|异想钟摆|溪流口袋|拱门|193
70|风琴/Arcade。沿线.mp3|Arcade。沿线|风琴地图|刹车试验|206
71|无名/花圃留声机.flac|花圃留声机|棉麻剧场|无名景区|182
72|寄件/01_月光速记.flac|月光速记|灰蓝邮社|寄件日|187
73|Polar Noon/Quiet_Latitude.ogg|Quiet_Latitude|Moss Relay|Polar Noon|225
74|轨迹/铅笔列车 [HQ].flac|铅笔列车|夏日游标|轨迹|160
75|Shelf Notes/Calendar in Ink.mp3|Calendar in Ink|Tin Orchard|Shelf Notes|188
76|雨伞/[07] 临时雨棚.flac|临时雨棚|刻度跑道|雨伞试验|228
77|发射日/水彩时刻表.FLAC|水彩时刻表|尘埃组合|发射日|213
78|雨季/雪后放映厅.ogg|雪后放映厅|纸船博物馆|雨季预报|197
79|悬浮球/弧光二人组 - 天台样本.wav|天台样本|弧光二人组|悬浮球|184
80|Slow Mornings/12-Cedar, Rain.m4a|Cedar, Rain|Willow Terminal|Slow Mornings|202
81|日历/再见，星期八.flac|再见，星期八|八角回声|日历背面|246
82|随身听/半格电 (1).mp3|半格电 (1)|可颂偏振片|随身听|207
83|地球仪/走廊里的钟.mp3|走廊里的钟|瓷盘乐社|一盏地球仪|225
84|刹车/故障自拍机.mp3|故障自拍机|风琴地图|刹车试验|217
85|Home Loop/Loom & Lake.m4a|Loom & Lake|Velvet Coordinates|Home Loop|240
86|不寄照片/镜筒航线 - 青雾档案.flac|镜筒航线 - 青雾档案|镜筒航线|不寄照片|237
87|深夜班/跑道尽头 [HQ].flac|跑道尽头 [HQ]|松木石英|深夜班|210
88|热岛/Relay-雨线.flac|Relay / 雨线|灰蓝邮社|热岛|230
89|西窗/透明节拍器.m4a|透明节拍器|折尺小队|西窗|242
90|路牌/发芽的地图.wav|发芽的地图|三角路牌|地心日记|231
91|橙子/门后有风.wav|门后有风|橙子线圈|夏邮|213
92|原件/档案副本.flac|档案副本|离线标本馆|白盒|210
93|备份/档案副本.flac|档案副本|离线标本馆|白盒|210
"#;

// Requests 33, 44, 54 and 100 intentionally lack a unique target. The possible
// catalog numbers are 31/32, 43/44, 52/53/54 and 92/93 respectively.
fn fields(table: &str) -> impl Iterator<Item = [&str; 6]> {
    table.trim().lines().enumerate().map(|(index, line)| {
        let row: [&str; 6] = line.split('|').collect::<Vec<_>>().try_into().unwrap();
        assert_eq!(row[0].parse::<usize>().unwrap(), index + 1, "{line}");
        row
    })
}

#[test]
fn independent_playlist_100_rows_20_recording_families() {
    let mut tsv = String::from("歌名\t歌手\t专辑\t时长\n");
    let mut targets = Vec::new();
    let (mut missing, mut ambiguous) = (0, 0);
    for [_, label, title, artist, album, duration] in fields(REQUESTS) {
        targets.push(match label {
            "-" => {
                missing += 1;
                None
            }
            "?" => {
                ambiguous += 1;
                None
            }
            id => Some(id.parse::<usize>().unwrap()),
        });
        tsv.push_str(&[title, artist, album, duration].join("\t"));
        tsv.push('\n');
    }
    let eligible = targets.iter().flatten().count();
    assert_eq!(
        (targets.len(), eligible, missing, ambiguous),
        (100, 90, 6, 4)
    );
    let songs = parse_export_bytes(tsv.as_bytes(), Some("独立标注.tsv"), None)
        .unwrap()
        .songs;
    assert_eq!(songs.len(), targets.len(), "source rows lost during import");
    let repeats = songs
        .iter()
        .enumerate()
        .filter(|(i, song)| songs[..*i].contains(song))
        .count();
    assert_eq!(repeats, 6);
    for (song, [row, _, title, artist, album, duration]) in songs.iter().zip(fields(REQUESTS)) {
        assert_eq!(
            song,
            &QqSong {
                title: title.into(),
                artist: artist.into(),
                album: album.into(),
                duration: duration.parse().unwrap(),
                ..Default::default()
            },
            "source row {row}"
        );
    }
    let mut tracks: Vec<_> = fields(CATALOG)
        .map(|[_, file, title, artist, album, duration]| Track {
            path: file.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration: duration.parse().unwrap(),
            ..Default::default()
        })
        .collect();
    assert_eq!(tracks.len(), 93);
    assert!(
        targets
            .iter()
            .flatten()
            .all(|id| (1..=tracks.len()).contains(id))
    );
    let (groups, rest) = targets[..60].as_chunks::<3>();
    assert!(rest.is_empty());
    let families = groups.iter();
    let family_count = families.len();
    assert_eq!(family_count, 20);
    for (i, family) in families.enumerate() {
        let ids: std::collections::BTreeSet<_> = family.iter().flatten().copied().collect();
        assert!(ids.len() >= 2 && ids.iter().all(|id| (id - 1) / 3 == i));
    }

    // Only the automatic choice counts. Shortlists and correct rejections cannot
    // increase recall. Reverse the catalog independently of the playlist order.
    let mut baseline = None;
    for order in ["forward", "reverse"] {
        let results = match_rows(&songs, &tracks);
        assert_eq!(results.len(), targets.len(), "matcher lost source rows");
        let actual: Vec<_> = results
            .iter()
            .map(|row| {
                row.track.map(|index| {
                    assert!(index < tracks.len());
                    if order == "forward" {
                        index + 1
                    } else {
                        tracks.len() - index
                    }
                })
            })
            .collect();
        let mut correct = 0_usize;
        let mut errors = Vec::new();
        let mut deferred = Vec::new();
        for (i, (&wanted, &chosen)) in targets.iter().zip(&actual).enumerate() {
            match (wanted, chosen) {
                (Some(a), Some(b)) if a == b => correct += 1,
                (_, Some(id)) => errors.push((i + 1, wanted, id)),
                (Some(_), None) => deferred.push(i + 1),
                (None, None) => (),
            }
        }
        let links = actual.iter().flatten().count();
        let precision = if links == 0 {
            "n/a".to_owned()
        } else {
            format!("{:.2}%", 100. * correct as f64 / links as f64)
        };
        println!(
            "blind/{order} retained={}/{} families={family_count} repeats={repeats} targets={eligible} absent={missing} ambiguous={ambiguous} auto={links} correct={correct} wrong={} precision={precision} recall={:.2}% coverage={:.2}% deferred_positive_rows={deferred:?} errors(row,expected,actual)={errors:?}",
            results.len(),
            targets.len(),
            errors.len(),
            100. * correct as f64 / eligible as f64,
            100. * correct as f64 / targets.len() as f64,
        );
        assert!(errors.is_empty(), "incorrect automatic links {errors:?}");
        assert!(
            correct * 100 >= 80 * eligible,
            "recall below 80% ({correct}/{eligible})"
        );
        if let Some(original) = &baseline {
            assert_eq!(
                &actual, original,
                "automatic choices changed with catalog order"
            );
        }
        baseline = Some(actual);
        tracks.reverse();
    }
}
