//! Synthetic test audio fixtures (WAV and deterministic `ffmpeg` reference streams).
//!
//! All encoded fixtures below were generated from pure mathematical sine/chord signals (zero real
//! recordings) with `ffmpeg 9.0.2` (`libopus 1.6.1`, `libmp3lame`, `aac`):
//!
//! Reproduction commands (48 kHz 16-bit PCM WAV inputs):
//! - `silk`: `0.5 * sin(2*pi*440*t)` mono 0.3 s -> `ffmpeg -i silk.wav -c:a libopus -application voip -b:a 16k -cutoff 8000 silk.opus`
//! - `hybrid`: `0.35*sin(2*pi*440*t) + 0.2*sin(2*pi*5000*t)` mono 0.3 s -> `ffmpeg -i hybrid.wav -c:a libopus -application voip -b:a 32k -cutoff 12000 hybrid.opus`
//! - `celt`: `ch0=0.45*sin(2*pi*440*t), ch1=0.45*sin(2*pi*660*t)` stereo 0.3 s -> `ffmpeg -i celt.wav -c:a libopus -application audio -b:a 64k -cutoff 20000 celt.opus`
//! - `switch`: mono 0.6 s (`t < 0.3`: `0.45*(0.5 + 0.5*sin(2*pi*4*t))*(0.7*sin(2*pi*220*t) + 0.3*sin(2*pi*660*t))`; `t >= 0.3`: `0.3*sin(2*pi*1000*t) + 0.25*sin(2*pi*3700*t) + 0.2*sin(2*pi*11000*t)`) -> `ffmpeg -i switch.wav -c:a libopus -application audio -vbr on -b:a 20k switch.opus`
//! - `webm_opus`: `0.5 * sin(2*pi*440*t)` mono 0.6 s -> `ffmpeg -i tone06.wav -c:a libopus -b:a 24k -f webm tone06.webm`
//! - `mp3`: `0.5 * sin(2*pi*440*t)` mono 0.3 s -> `ffmpeg -i tone.wav -c:a libmp3lame -b:a 64k tone.mp3` (includes LAME encoder delay/padding header)
//! - `m4a`: `0.5 * sin(2*pi*440*t)` mono 0.3 s -> `ffmpeg -i tone.wav -c:a aac -b:a 64k tone.m4a`
//!
//! Reference frame counts and channel-0 RMS were computed via:
//! `ffmpeg -i <file> -f f32le -acodec pcm_f32le -` (`sqrt(mean(ch0[i]^2))`).

/// Synthesize a 16-bit PCM WAV stream from a caller-provided sample generator `(frame, channel) -> f32`.
pub fn synth_wav_i16(
    sample_rate: u32,
    channels: u16,
    frames: usize,
    mut sample_fn: impl FnMut(usize, usize) -> f32,
) -> Vec<u8> {
    let data_bytes = frames * usize::from(channels) * 2;
    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for frame in 0..frames {
        for ch in 0..usize::from(channels) {
            let s = sample_fn(frame, ch).clamp(-1.0, 1.0);
            let q = (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&q.to_le_bytes());
        }
    }
    out
}

/// Build a minimal valid Ogg container around raw Opus packets with a custom `OpusHead`.
pub fn wrap_ogg_opus(
    channels: u8,
    pre_skip: u16,
    channel_mapping_family: u8,
    packets: &[Vec<u8>],
    samples_per_packet: u64,
) -> Vec<u8> {
    let serial = 0x4146_4649u32;
    let mut out = Vec::new();
    let mut page_seq = 0u32;

    let mut opus_head = Vec::with_capacity(19);
    opus_head.extend_from_slice(b"OpusHead");
    opus_head.push(1);
    opus_head.push(channels);
    opus_head.extend_from_slice(&pre_skip.to_le_bytes());
    opus_head.extend_from_slice(&48_000u32.to_le_bytes());
    opus_head.extend_from_slice(&0i16.to_le_bytes());
    opus_head.push(channel_mapping_family);
    if channel_mapping_family != 0 {
        // Minimal mapping table for unsupported surround test fixtures.
        opus_head.push(1);
        opus_head.push(0);
        for c in 0..channels {
            opus_head.push(c);
        }
    }
    push_ogg_page(&mut out, 0x02, 0, serial, page_seq, &[opus_head.as_slice()]);
    page_seq += 1;

    let vendor = b"affine-test";
    let mut opus_tags = Vec::new();
    opus_tags.extend_from_slice(b"OpusTags");
    opus_tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    opus_tags.extend_from_slice(vendor);
    opus_tags.extend_from_slice(&0u32.to_le_bytes());
    push_ogg_page(&mut out, 0x00, 0, serial, page_seq, &[opus_tags.as_slice()]);
    page_seq += 1;

    let mut granule = 0u64;
    for (idx, pkt) in packets.iter().enumerate() {
        granule += samples_per_packet;
        let header_type = if idx + 1 == packets.len() { 0x04 } else { 0x00 };
        push_ogg_page(
            &mut out,
            header_type,
            granule,
            serial,
            page_seq,
            &[pkt.as_slice()],
        );
        page_seq += 1;
    }
    out
}

fn push_ogg_page(
    out: &mut Vec<u8>,
    header_type: u8,
    granule: u64,
    serial: u32,
    seq: u32,
    packets: &[&[u8]],
) {
    let mut lacing = Vec::new();
    let mut body = Vec::new();
    for pkt in packets {
        let mut rem = pkt.len();
        while rem >= 255 {
            lacing.push(255u8);
            rem -= 255;
        }
        lacing.push(rem as u8);
        body.extend_from_slice(pkt);
    }
    let page_start = out.len();
    out.extend_from_slice(b"OggS");
    out.push(0);
    out.push(header_type);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    let crc_offset = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    out.extend_from_slice(&body);
    let crc = ogg_crc32(&out[page_start..]);
    out[crc_offset..crc_offset + 4].copy_from_slice(&crc.to_le_bytes());
}

fn ogg_crc32(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

pub struct LibopusFixture {
    pub name: &'static str,
    pub channels: u16,
    pub expected_frames: u64,
    pub expected_ch0_rms: f32,
    pub ogg_hex: &'static str,
}

impl LibopusFixture {
    pub fn bytes(&self) -> Vec<u8> {
        decode_hex(self.ogg_hex)
    }
}

fn decode_hex(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    assert!(bytes.len().is_multiple_of(2));
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0]);
        let lo = hex_nibble(pair[1]);
        out.push((hi << 4) | lo);
    }
    out
}

fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        _ => panic!("invalid hex byte {b}"),
    }
}

pub const LIBOPUS_FIXTURES: &[LibopusFixture] = &[
    LibopusFixture {
        name: "silk",
        channels: 1,
        expected_frames: 14400,
        expected_ch0_rms: 0.3522,
        ogg_hex: concat!(
            "4f676753000200000000000000009277994d00000000a9560d4c01134f707573486561640101380180bb00000000004f",
            "676753000000000000000000009277994d01000000263c6d0c013c4f707573546167730c0000004c61766636332e312e",
            "313032010000001c000000656e636f6465723d4c61766336332e312e313032206c69626f7075734f6767530004783900",
            "00000000009277994d020000008f5dd3d410422b322e362f2c3230302c32292c2d1e48836dad56a3e1d80000044ff554",
            "8506a35d7b3f683ea3d9d9c35486e1a8dc194fce01dc1663c38931eebe1472945e673257383bb98e045a16185ce718f8",
            "651618e448ade41f57e329bc92a5a0b054995ae8865744ad9eba6aae51dc06eb4155ab7091b67b878086569cec1a9948",
            "a28a796fc961da0c817a105ad13abbec5499a9a156919d46b7ad95569e7c738d183d76ff858acb566a67133fe632cc60",
            "4548a28b4c1059d266ffc81e72f820fea33020f7c776dbc16e8f416e888d5e706b7fba12b67f3adcccb964b74db00848",
            "a28b4c1059d257c4503109a82eb557e0a324dab591305f997a854260cd1232eb939ea6ba3bedaef6c9d4f6e33356b88d",
            "0fc70fbdc048a28a796fc96c11197f385f9193166d0d96b3f9874ac90af75fca1a24ca40f56ef13a62ba762387108289",
            "ffef7d8048a28b4c1059d2613ff7880bccf1a859e63b87d41f9d60fc9201bae33b68d2584dbe65d7989d1d304af7c94d",
            "48a28a77bc17c025504699b9291a975e9aa9f349c7d360bb61d7049ab8c0f0801b32a573a14291b8cebf0a86b2684ccb",
            "02d848a28b4c1059d261400dffc0ac37bd58f7dc054a04fdb27975a8ab5a614d5fb98bf59fb9cfdafeb13f96b2ac73dc",
            "bec148a28b4c104d00a33f75503771fce1a2c3daf76bf7a3ea0ea28079e4c0ad5380d210caa40e7e3b8b304d6e5f390d",
            "8a8048a28a796fc96c16db75bedf50c56063bb6b44becac7b89d7affb21694f9f242dfef264d9b86e767dcea9bd048a2",
            "8b4c1059d2581802ba8273ede3f9bf919199246cb560cce829fb53a84c971af0ad2db63dd65145fe5e5fa678036160e0",
            "48a28b4c1059d266d32e1076720c6322d6d993e24519992459325052bb94c3f52ee7daff48a906fc0a48a28a796fc962",
            "462b69bab2bd3cf9d21c99969c90419add25ca7f8ecfc6f862cec69d35cea13caa2881660348a2f17ff4afdfbda8d8ee",
            "663c1ef08ff469c9a3cc32ccf75e588b9765fa0b9eb9dc71dc7f4cf73a865f10b2c04806564bcf6e7d8af5cfa9b10365",
            "fe4bd7272933fe8284f673419160b4c0",
        ),
    },
    LibopusFixture {
        name: "hybrid",
        channels: 1,
        expected_frames: 14400,
        expected_ch0_rms: 0.284546,
        ogg_hex: concat!(
            "4f67675300020000000000000000adaccba2000000005f506d3301134f707573486561640101380180bb00000000004f",
            "67675300000000000000000000adaccba201000000e7852180013c4f707573546167730c0000004c61766636332e312e",
            "313032010000001c000000656e636f6465723d4c61766336332e312e313032206c69626f7075734f6767530004783900",
            "0000000000adaccba202000000e2599bfd10574f484a4a4e484a4b4b4e4d48484f46688455a48406d1c90882b4106423",
            "0ac4d099251fe1adea6a38b74f7032cdba14ecb8b91a18f0e8913475e22c3e14f1519db7f52afd8b266c72a527e594b5",
            "941758f622373b7b36c856e860284c9fcd8b499c6b365171db68a71c7e45002f181a2a0064935691ccd00c561af0b734",
            "ceae68f19a75761ff8d43d4fe53edbab16181c74a042a411191da5ff3f0c177a7bdb0cabf642922c8192eeb51f365d53",
            "c70b09aa53a207c068a27587eafe2c7beacc6855cf79453c0e966c260812b2afedfb6e51d9a3451842962506022debbc",
            "351d782d3c91dfd683469656809c7730324f0ad5f73c6495d7421793caff877f68a27587eafe2c7beacc6855ce9874ae",
            "94538eff0e89aa41211401264c99d275f1d1be6d4aa439ee14927e4502a67a56dfec803e73afb5ba1433442895a1fb77",
            "a53aa08450f4e1b38d4868a27587eafe2c7e1ab5c7d485fd08b6caeefeb6988d4092dd72692e60633728398f917f7554",
            "42d45c9eb0984c0a5b449dbf1ef5da30313a7d56a979dce1221d34b09a01e4dc0c81fd8968a27587eafe2c7e3a98948e",
            "7e46d95c923d3087a0f6c66c434b747aee193d47f3ab8eec7335cae1605345a97705f8ee13f2b0d117252b2b828b958e",
            "133ec07b0b0807889e022dffa6f3225b608868a27587eafe2c7beacc6855d062f880691ef5fdd759cdaa5c30f3709b97",
            "f8653058bb1c22addfc91a52193b5cf9233f64e3816d101bbbf2ee2eeb554f1c07cd976869aa53a207ff68a27587eafe",
            "2c7beacc6855cf7d7315e91c83b84a6e53bfb66ebfacf36c9fa55fa38cdd757ff56b390a3d1d4d2f8afd43e003bc8b6f",
            "d9a453f6d012a804c73c6495d742179fc3a795ff68a27587eafe2c7beacc6855d14919a0ece186d852c1912290801245",
            "e242852b4a26a08b17afcbb75c0f6d7d37a2ee68a39f6304b73f6b2cf6cdadfdae94ea8fbea004648450f4e1b38d4868",
            "a27587eafe2c7e1ab5c7d489cdaaec7717d406adf04fb059da45b6f5827acf037c901ed12f1c60545528005d6a4127d2",
            "dc7d994fa0f9fd83b03abda5fe584ce277384a01e4dc0c81fd8968a27587eafe2c7e3a98948e7e458a461f653ab23714",
            "9d85e5894cd1ff3785e539ed983041921ec69dd8994c1f9152b6195b6dda174032302482584f8f857f9516e22786c2c2",
            "01efa6f3225b608868a27587eafe2c7beacc6855cea1ac6a9242b549ceb84fd770c1e76bb6cff654ef6aaec93303b2e8",
            "d68ca548b99f97d990e6a278da3a0b64a64193b51b682b28b628d32a00a76869aa52ef197f68a27587eafe2c7beacc68",
            "55cf79909153c7f3484142638c8f1d4e3e58b6cb104d241d409dc29feee3dbc50a11f605182ad1820f50d5ba357d2b0c",
            "92ba8098ed5f7e2b03775f877f68a27587eafe2c7beacc6855d146ee56ce654a872b45a1470e2bd76a7bef2b14fb0410",
            "d0003367f33edbf520b93039112fe613c17d544967943a7fefa977a53aa08450f4e1b38d4868a27587eafe2c7e3a9894",
            "8e7d870f4a07a1fd8efddacf75081ea67b0fb78ffe9c19e6fd333fdfa8ca39890e666c309162dd5b0169094f5c6451f0",
            "77a7d4aa765cb6584ce277384a01e4dc0c81fd8968066df760953508ec26ee6d72f7bd504ece1fdf654a5ba5be2f8c4f",
            "297cdbcfbdef5a7076ba1d0d8131fe09591e751c82e2e0997ca44edd227192c377059822e9b6bdc27dcb",
        ),
    },
    LibopusFixture {
        name: "celt",
        channels: 2,
        expected_frames: 14400,
        expected_ch0_rms: 0.317326,
        ogg_hex: concat!(
            "4f67675300020000000000000000d552587c00000000a89618dc01134f707573486561640102380180bb00000000004f",
            "67675300000000000000000000d552587c01000000a51205d2013c4f707573546167730c0000004c61766636332e312e",
            "313032010000001c000000656e636f6465723d4c61766336332e312e313032206c69626f7075734f6767530004783900",
            "0000000000d552587c020000001804a5ca12ff3ddcccc2d0d5d0cac4d0d2cdcecccdff3bfc7f06e3eefa2bc040b77c71",
            "26c6d0eb828cfb3a7fa9ac0ce1c5c498ba3b605226a0e4a1fad1ccc52cc2a135c9d26273c3d3bbbed6d4fc8fa7666a08",
            "769f66d63e8c3bbabc51d3cf1247c5e23aaeaccba0fbb4054f878d21efeb3efdab62dce0333f43c55501d6a8fd090f13",
            "beb1a0f07bb7e1f6dbb909079227e4c807d74530029800c66fcc19a64a6e500813483b64aa66eba574ec37f37813e84e",
            "c47ffa1de185f61bc7fe6bfb94d000000000000000007c5ccb7211f52b8a5b5ab6183333b221cfa110e7d099dd27754f",
            "957aa44a5f15fe7a5052c8ea54ed4b404ce3f8f21d288e5515537b3f20cab1395f0ba4f84a038297f8592d499005fee9",
            "8a85e7ac6cc5c8838674d594b56995692c513a4bc24cc9597c7745d3015ce29562c51e0eb9b319621593e0abd3bbf660",
            "7b08bbdfe662d305407faf731768bc4bfcc583ec87a156503dce24fcd23c98a402043582b6de489f3f5bf5b40b0febeb",
            "733c75b25fe9c9d7cace999ee94f35d4696e75a6331dff46f35fa4e84c4e446502e2063c19e7bebe148b653ce4d03aa3",
            "63d32e9226b898ddb6423b5bca72840abbf5e8652e3f07b72c3026fbb623c9299f93daa1a2266e9fbaf6d021e3e78f38",
            "558b2247d377f57d811d86fe4b193b547d2ddc51dcf9b3eff8f6b9ac317e2792fc81ea63efc631ce0e431f8abcee2083",
            "cbb70078f9c8cecee7afbc9c84b5ab354d9cedee21ecffd5bdca4dd628b408df77a361e73ef121ad41277b5bfcc2db91",
            "cb5c1ab565b4a2ceea95d92701ff2848910046a5e85e474589fa92dddc3eae23aebcab2ae68fd0e8f5961543f605da7a",
            "e3796fb7c18f6475ebc537576152c544670753995bd8f2aa09a6bc0d15340de354c22d636475d71028cb71115821a190",
            "2a02fbd682d2a17082d2066ef12c0c215ac69bf21f052027189e8f05784aa33566405e29d9d435946731ebe2603ac68b",
            "f3a2a4cda782996238f050e1f41f99e92d1255df2f708cdd0b6269207358ef325c98afa55935a835e39912b81b0db527",
            "97831fbe5e6d235bfcc07350570d876dea5beb13e772f0580a91d37cd21b9fd9f3efcfc8306289a15d0d0d2efe9362a2",
            "e4abfbe66372e8059dd9fdb7c4d8c261b8fe753b47720f7be96fdb6a4d397dd3d9671115068fed09938c494a08d1ff10",
            "557078890d13212f14f31db750d6db96873ef01e392998bcc3781e6dd39388dc9e600d89e26743c1dfb9fd5f6da472ce",
            "5142933d67211c921b72e3ccc95ded0f3f257391ff6bf5d324b685178db1e9b3823e3bb2fb7e677fbe2df3a6dde2936d",
            "f71d3df50b613711235bfcc2927e1556de46bbca4f404f18bdef8a7ef512b70f05804737ae96db5b3315f5f95caef427",
            "86a57663afe5ddd1a8bacdd4e4c8d0babc95b90dfe7356d6889610679a0ccd3bcac948cac5a6d5b51838ed5a2e3cea76",
            "0a323340700a419ea49cfcb5af25eb86542fcab333fdbda975d1b547824ae60ad6f237e177434189f50288542bf57481",
            "6cc477a9a15effbfbf41e7448ee2eb7f5395fce8444384cde10fca8cc053b4a49807b59996b7dc2a77e7a8959af28006",
            "0af276a079224ad3df2bc6a446f22b43feb9895aae0fc20fcf5bfcc2997ec7f95f06ebf9845bdde5268236589558264e",
            "87a875cef47fa096debd2df5d5ae3abd9a6fdfedb89945f246f14599b6c5eb135c9c55a0c23e5e8893de38774afaf0ed",
            "ecb3731b5ac8fd6f0136c83e63b8697c3ba4685d4064063542c98132e273e9ff47ee6fc6f4b112fe79dd7e330385657e",
            "9818742cdafab4f0343680959a159e5b4f96e66f4923d7de88b8297b68844ecb9297ffb3cc2388c3e8bc4ea49df5e761",
            "127152fbeda1817a457f02322d35e5fd0327c689503af0347f8cdbbd13c54e399562570b281df2952fc257107e7b5bfc",
            "c04ee3dd96b226fe5a9aba114090e5bb8191b43cbde054fcd7e818034fad16244de783670a45304acb42bac63ad3c6f6",
            "d1074db9f1c64a1796539b1d263bf976800dc10827cf74761dcf32b5b84cda7a003936691e94087f8ca018865e2c1402",
            "0ef391c20187ca365d05ae0b6e3e78f387a9eafbfbaffbabec08eb5c1087b2d45928e5fd6ee28fb14854aa93dcf39fec",
            "3c1defacdc2e32395abda4abadd100cea7cabdada3a181225f2dfb5692867110606531a2da51c201871a9787e5e668f1",
            "a6de9ccd3a66b76142407241a0075bfcc297fc5ed134570aeee2ce7a37f16cc325210c056c6855846ebbae4235b4080b",
            "fc3c16a002af77bd7a22a5a8104a829b5f163d813a998b1afb81c5169baaf3b7c8122898a550b71e6e1b19c68b2fd032",
            "2bf2f1eb3a8ddac5666fa181d88332683fa3a2f2b62d814ba88105a40cdde2581842b58d37e43e0a7188093d1e0af088",
            "cd5990178a76750d6519cc7af8980d11d6fce8a93369e0a6588e3c1e70fa0fccf496892aef97f5b66e85b217207358ef",
            "325c98aa206c96258a739912fdc0ec2ee6983c6e75392d3f5bfcc07350570d876dea5beb32d7a753daa66317a839627f",
            "e7faab400cc41e4cedf029e4664d87ad5052f9a4e08cf129ed403ab022f5ced6ab35a334f113e32c4a0cc0e282cf1cf3",
            "2faf3154f449f6263ddedc80d4e24f1e9dd813c754e5be634bdb9601e98a2d4a1ab6ecb56d8e7de03c73fe4883f6f7d8",
            "9966b2da817e2ef7a8791331dfb9fd5f6da472ce5142933d672011921a20f9e3915d967257391ff6bf5d21ee0728bc6d",
            "8f4d9c11f1dd97db701a736c0f8e9b778a4db3dcb93df50b633610a35bdcc27b3f56d13ddbaf1d367b1208d0035a2488",
            "43ab3d43d3ada4c93764a364d7d9a5a38d51ce504e783267da81b7c97336f19ca85f6f53a59bc346be315287628d66c7",
            "af380822a6925a9c7acec88c7a0a7f45deeb062a4873b7cbdbaf66b31320dc079477bc2051912a8dfe8d0fe5e13f31eb",
            "45e8a441cafd749e1349965345df73d885b0c2f7f0375529d20034ee85630ff5e6ae15f297326510e1c578707953180b",
            "11e3f58354acccb4635059d87b115764a0c17072c9dda81cec118957125e4b1bc8ad4fb6b98956ae0fa67f4f5bdcc299",
            "7ec7f95f06ebf97b8f5e3f4919b3c2c592096556510915866763cb354814da6f15721429e7a75f1ef7f3bc835095cfb1",
            "fa037a3745c2d914db1cb2b412a277faea67382e4d06eae0ddc3554fc091231a2abe0901aed772eba7329f995d05d869",
            "b4989a1f72834acc0abf72637bd9c07a9c18742ca1021847086a5f9f2cff6028e35761ad05b61e8bef0f234b2df97bb3",
            "6aacbeb6d072d543e88c2f13a9df74285dc70f552fbeb63dbbd223f8116df4d7a29af4838d99983af0352b1ee9b45fc9",
            "49895c2ca13df2952fc257108e7b5bdcc04ee3dd96b226fe5a9abaecea0243f6367ed9daccb3aabf54d53c8ffc869cec",
            "847b610b266bafe8c7b972414d31946b78dc95c1f9c270e7295113829ff1353d2433c82e612001349e2731b2bdef5111",
            "ef9117a8bd6ece9f6cca61db24efa5abf40f08ff3f0ddb0f3d42931825900891fdd7fd0472bdf1da6e2fd96a2c947b13",
            "9aee28fb1487987f4b11a84829a261475f6ac7c6e16ad5ed08a0db982134efe5d976d1d4a590ba2b569285e49eb8f516",
            "12da5559a58cd3538f1a3ae68ddbae9ccd3a66b76142406241a0875bdcc297fc5ed134570aeee2d0624f85086345b8e8",
            "6dec6445ef58e1a50f740b3e365fa29a97d9b02a1c4f81b3585bdd9f5951393d5d3aa1e057024eb9f70499904b40e813",
            "d1a45d124389b8b7df855e899e7f8e1e33fc6e187ec0a2420492e731844092e6c3f9899f80e9bb8661770150bb8528ac",
            "c56ec1f8eb47d1e492af556386012dca3feb1868c035946695319973ed8d11d6fce8a9336a4b0573e20cb2419ca3dccf",
            "4968929a64b7de93b96858c99f2bbcadbb40ade0fede4a1eee5be50cbfbc0ec26b9a60e86e75391d3f5bdcc07350570d",
            "876dea5bea8ff3956d737b4f8960aec6c068799f21c3b8c8d6433a9e8e102d51c43447e68310988597fc229585eb8da0",
            "75db2b5fb8b41112811afdd8d9a5ef3c6cfe4198a942e40d74a7905cea873da88f858e7ef5a99c5ec8f34fbc07436265",
            "e94f8851d687a1e6bb6ab33e4dc3293edd14925230bc5e0b2d57439174c32426ac3d40364abc9e91cb03ab29ca290422",
            "a57ffd9eaf72e3cce778cf1a4d426912c8bc474aebe828cb67a748f6310d8d7377f15aeeb704fd6dde364db3dcb93df5",
            "0b633610235bdcc2927e1556de46bbca4f47f001542a3bbae5cd075cb1c91024c64b285628b3cce07ff564ba7dc1d865",
            "ee1d4a6705cd200467f049121122e23695b1d1edcb9ec8169aaa616237ade92685bd21e9b6941e574371eacff5db796b",
            "608ee23facbd45e041a3958644aa37fa4f6e9f0495cd7ad11028fd3255b9a6954a64cb177dcf625b0c2f7fdff72aa660",
            "0d3ba158cb857ca3fd79a5cc994438715f087e546602c478fd60d536732d18935d3bf3d455d929400304db7da81fe572",
            "8957125e4b1bc8ad4fb6b9895aae0fc20f4f5bfc7f0699dcc5cd859d949c936af01d31a2f6adb28ba17be2ed881abd6d",
            "1fe5d184ef9fdd6b2877e98232dfad051a85d4eea064f50efe23aca60ae50f461e2da8cb08365cb4e9d3c5f9b58f3fce",
            "8ce34154150821cd4e440534e80d167dd0cf71c0947d3dc47e12e59884a1208608d284c19e33128dcca475f00229086d",
            "61f32b9428bac4c11fb45eaf890898162a0af5a27a4a99237c7184c095d81d0a84f50081f74c94ba5c56499418676d4b",
            "2ffd991140000000000000073ed05cb35e07ecb624adba37e7f6a4210c58cb3f6c659f8246f790fd690f6f073efca96b",
            "482f635a6aa926b92b1a582745e7a505f9e17fc0cff99eb7803b3852ddd060e45bc266854500f365326a1bf9dd54b5a6",
            "58ba292032f659a85bf780b5c28790c556b0b0b78510c2d70fc7e58f6347b08bbdfe662c3e4ce7ecc86e5e2b2e",
        ),
    },
    LibopusFixture {
        name: "switch",
        channels: 1,
        expected_frames: 28800,
        expected_ch0_rms: 0.220589,
        ogg_hex: concat!(
            "4f67675300020000000000000000815e558000000000131ee88e01134f707573486561640101380180bb00000000004f",
            "67675300000000000000000000815e5580010000002f95a633013c4f707573546167730c0000004c61766636332e312e",
            "313032010000001c000000656e636f6465723d4c61766336332e312e313032206c69626f7075734f6767530004b87100",
            "0000000000815e5580020000008e35edb01f4c3f2d242429392d51423426221f1a414555a6a4a6a3a5a5a4a4a5a4a4a3",
            "6778825c0934865d87dea0146ded3566fcb5019099140f324a0a24645d4a2afea28523534e6f04e7b1b11ed809bd26bf",
            "8e59b6111bfaad79c725c2be25673d5a02e28f709c0fd355942339dbf178a8cc687b5e9ce2849c759d2dd60328d46f53",
            "89f67c70e74bfc351b4aa58b02344ab54364eca14a95716c9ea8a447c8f4f369d38ba2aa858c867a3993a62978a14219",
            "78f4b31235c133869ec8e138d7a593169ba5667f1262275c1aacb186f27fcb1800b5c5590577d969d978a1421978f4a7",
            "41ca015b5c058882edf33b3ac120c28894545ab0c94fcc6c61b4e8aac278a0d6c3fa4af6b330b18c7603e9f5900886d2",
            "b000bfee46df36a3507bd18a6925e65dde789cf662c075ba5b4a954976924f19dd8ab39e991aeac4019b7037413e4b2f",
            "a0295a0cf16e4919455d789afa6c6ce2ca4c4a2c00ad9ae8d9d1cd2d0f0b35811511afcd30dd5c5706281bf1bb4f6928",
            "f87be0383ecf59eb1ffd9c952d9f1701966cde78034d0232e0913e096876d2748ad2fc7ceb0e56f721ae908db51f4887",
            "057caea4f36c33d37c90b99fb42e147e7898a44dd6eff793879bd3e6fceffc780cd114ebdbfc4198d1a8afe27d8ab879",
            "9d06506d076e40ffa98ab1b9d07f7a919e2ac4d661ec720eb71e8c0fc93129df7b19aee945c6270a2b7838c17aec6a06",
            "1e4899eae698197444adc848aa298dfb6e28a1e45b44495f7e4752714d4465c2fcb72cdc69e042226727a3329475f5c6",
            "5603b7764dc36745519dedbe8919f25106c7c8489bcbaf62b938d70c74ed428f806c2523522e7f46ec98518816749b4b",
            "741a40425b9cb1b866c78508a8a24209310d32fb913790489d9b54cdd93312a9976a954447c57fc6890c766513a43d82",
            "0a01c07c21aea3bf549e499a48489ee3b52cdd6ec7b5609f932ba7753c143bc1ecb166b1c035336fc5a5aab15e204048",
            "9fc39a63ea6562174f7ef9da73703afcea3e642581a5640310779dc7beb0489e7418f92fa3b90ad09c77c3223a916408",
            "ddb915429871f8c048b2b4ecf45dc8e12d717921553548e4a6c05c9a8cf9be278e43ff29765dc8d8b6a33cb2f2343366",
            "ba7fb6b66eec4fcc69ba238803dfc898674ffeb278818d0bc048a3543084309af59130562195d850d1a731757df9663d",
            "99e453ea5e864e7b4b23441878997ec06609a22838c90d2cdeba618bf9193b89bf9db95e443b22f08f58003bca0148a1",
            "3d909076239c4b5af3f0bbd1e16fd3db4bc0aaa0643889e5e2acf8fdb52a18b974d4e734b097c6879ba259e407a2ade8",
            "e25ab0526af6637c7f2c780c7edb18f1cab8e807ccdff5ee287b8dcce14299213d580ef8514233c562571c3f680c8d4d",
            "1ad77882cf55115fa285568a1429438cc7a1d16a439b0af2ecffeb668ff1d508a8603a90ec967392cc7f8dbc920eca3c",
            "351497921522bd44056fee1dcfc7bf8ce19c2ea2dd38a1159c782931a004cd2d8a4ceedfecd7ada20dad0e2309ac29da",
            "a722fe2130f3fa08ba000f7918fe7e167a319be04ce733d3e2db56392b3b65f8b6b4bbeefaefe1f1e9cdf957b2e42ff4",
            "4705538b6d2bb1e365f89c4a4da37584d8c8aaf400a89751d2096e2e45e56cd9b399ad887a6e9ef4db9c65d8fffb8156",
            "f5aa2b5225c2cb24690c03c8c984cde0d2c8fa6f2f977a5ea9f9e0c7ef12f21626447b9362670c9c96c5da987e51ee7b",
            "72d8ccbd6ac38d366bd587c8b2f8da4cc16a485e3a5fc3cc35775930ccc1c158a1ecca24da9cdf14fb40b7308d245bb5",
            "307d92b7e5a799f557b5955d98a3129ed655c3f65b92065f4d195ec252f8516631927bc1cb42b997ecfe85640aef2d5f",
            "fbf01d39c82850a208ac7c753aa0ea6ee7a252ffee7f3d2eb49725e4706ae1da5acc1f603cd0e3efb987b1968006387e",
            "17d629f8c2df8eb3582c35c9cd2fcb990fc7231e2fb00cc15cbb18bd59ec38d3628e27779970ea2ac26b0a94e26abf88",
            "4a389acec63426bd37130058c9deef131d7ecd7e1be035595a5222df94538af427e7559f5a7597958323a9f0868612ba",
            "bd9b2ff8538e68721dcf6bf2e1f8147f59b08989feca4b0d1010209154b34555cf1aa906e2303ff8dcae5d977c3d3364",
            "f415fe7b6ec4df6a371e92e42006b73e0e6b9a886197d28cbdf312407a1922c942e4e30f793b25cafe0bb1996405c38d",
            "366bd4961ab5a1c46135853b54e45fc4261e7f4130ccd5ca335b9dd1cc66f8027b4ac7debbd0b1c959db58c9b9d4bddf",
            "5de2c2fc737e55ed20ba02fecb94cba7461745e0218af89c4a4da37584d8c8ac93695d9ece91a4010b563c7fca1428e5",
            "1224330bf9e6133195277ff2e6e5c2fccb0befd4887a24d77752e05474b608d96acf86fe3278a16cb7d8541ec3b4a0d7",
            "46c5f79d634cb154859f288a929e59a5b0a571f92912130b0f9165f1b49982d490bc74bf87986aeeb261998382b16a86",
            "cc30550cdf14fb40b7308d245bb5307cb834d76dc3f557b5955d98a3129ed6557d92f727461f4519dec552f85166318a",
            "cf897ebc9e842500467de2435aba48949314d9b36a8572315e6632bcade1fb03ffac07e4706a278559ae8229a1e7e93e",
            "8730bf10f7571a81e1cbf009c3f5a51067fcce1130016d7ad1973f4040e80d140f4dc973f2ff8d2cb567b0e34d121308",
            "a3fb70ea2ac26b0a94e26abf884a389acec63426bd37130058c9deef131d7ecd7e1be035595a5222df94538af427e755",
            "9f5a7597958323a9f0f68612bac19b2af8538e685a381db5de82f9c41ace19c1e03ff209c82126cd9c22bdc84bb99817",
            "6b9ccccaffeb32c7bda2bcd5b54e875cbf86d829aee773d92e0a3d803e99fb45b8691509f8cf35dcfc9ee0f5738ebf27",
            "b13de7ba1dfbc3a9a5b3d6aeedfe890984961ab5a1c46135853b54e45fc4261e7f4130ccd5ca335b9dd1cc66f8027b4a",
            "c7debbd0b1c959db58c9b9d4bddf5de2c2fc737e55ed20ba02fecda976a726174700218ef89c4a4da37584d8c8aaf400",
            "a89751d2096e2e45e56cd9b399ad887a6e9ef4db9c65d8fffb8a1c02f4c75225c2cb24690c03c8c984cde0d2c8fa6f2f",
            "977a5ea9f9e0c7ef12f21626447b9362670c9c96c5da987e51ee7b70d8ccbd6ac38d366bd587c8b2f8da4cc16a485e3a",
            "5fc3cc35775930ccc1c158a1ecca24da9cdf14fb40b7308d245bb5307d92b7e5a799f557b5955d98a3129ed654d26f8a",
            "f0e61f4419dec652f8516631927bc1cb42b987b223cfe935efaec795ecc6bc71e3c7d2e16561f629c3ea276c58bffa08",
            "7ddcb199cb067782f6e24f6ee80e12fb509e8ae87c8826bca9916bd0a7293ff645d6148a7de405cf467c509e43e620a9",
            "58eded6d8c5eacf61c69b14713b84d70ea2ac26b0a94e26abf884a389acec63426cb3f130058c9deef131d7ecd7e1be5",
            "b5595a5222df94538af427e7559f5a7597958323a9f16f4652babd9b2af8e37950e0344a1ab33daad7ac20bedadc8eaf",
            "10453091225ea4a641c24ad3817ec9677ffb6c03d05e0f4d4a5b5abc189bbf9459b218b430f871b53cdb6c9129433a48",
            "2542cba0b6bc42bc4dedf13645527fb3edc2612ad82da185409720ed126701d94ecb7ca3f9f02fb3818e45d0f410a186",
            "66739813edb422e7ad78194c3f316cd2be21edaccfee09dc2d3f9f81b5ffab562d1ba2171c98c424f97bbfa3a3867673",
            "e1f8516631927bc99a187c5adc7f7ca9eeb4fac8c71c8b000183070d5532339106e7039d7090ffd2b28fda0162e94613",
            "9efde7195cbe44eddde30c15299d44ff17b81150f3f89ef3ac4035870efc4fb70cd650ef41ca51a1ab6857a611296a53",
            "7401ab43af6603c8ad6796e38e042ce2d8389ace6199696a6580cb1bb40fd149286246c47c9b23e6b5595bb94f4489fe",
            "4af427f992345a759686b3d02f2b6f44ec53ba2b2af8538e68721c4a3a518c4a75a36e14f63bb0ca4e0c6aa54adc14e5",
            "187c13e0f5e1c456bff9c72a5e99be81684708ea5674057442690080ea2f5ada82b9dc23062b3c6f3c2af54975c75814",
            "3a0cbcb51bce2f0ffc622563b1996405c38d366bd4961ab5a1c46135853b54e45fc4261e7f4130ccd5ca335b9dd1cc66",
            "f8027b4ac7debbd0b1c959db58c9b9d4bddf5de2c2fc737e55ed20ba02fecda97734e756bde4238ef87c2b8334ee49d3",
            "fe996455b395a447933091efc3e47370b75edfa7f00a500b72fc6460d2cf6b3580b18a434b89bb079f0f918dc1ff9b4d",
            "60de2d291e28990a85e9f6ff3dabd8ca73fb8e5d28f1792d42c037f2286f053f44a2ab799406742500d04642469f72",
        ),
    },
];

/// Extract raw Opus audio packets (after `OpusHead` and `OpusTags`) and re-pack them as one
/// packet per Ogg page so tests exercise multi-page Ogg seeking without adding new binary fixtures.
pub fn repackage_ogg_opus_multipage(ogg: &[u8]) -> Vec<u8> {
    let mut pos = 0usize;
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    while pos + 27 <= ogg.len() && &ogg[pos..pos + 4] == b"OggS" {
        let nseg = usize::from(ogg[pos + 26]);
        let seg_start = pos + 27;
        let body_start = seg_start + nseg;
        if body_start > ogg.len() {
            break;
        }
        let mut cursor = body_start;
        for &seg_len in &ogg[seg_start..body_start] {
            let end = cursor + usize::from(seg_len);
            current.extend_from_slice(&ogg[cursor..end]);
            cursor = end;
            if seg_len < 255 {
                packets.push(std::mem::take(&mut current));
            }
        }
        pos = cursor;
    }
    assert!(
        packets.len() > 2,
        "expected OpusHead, OpusTags, and audio packets"
    );
    let head = &packets[0];
    assert!(head.len() >= 19 && &head[..8] == b"OpusHead");
    let channels = head[9];
    let pre_skip = u16::from_le_bytes([head[10], head[11]]);
    let mapping = head[18];
    wrap_ogg_opus(channels, pre_skip, mapping, &packets[2..], 960)
}

pub struct CodecFixture {
    pub name: &'static str,
    pub mime_type: &'static str,
    pub expected_frames: u64,
    pub expected_ch0_rms: f32,
    pub hex: &'static str,
}

impl CodecFixture {
    pub fn bytes(&self) -> Vec<u8> {
        decode_hex(self.hex)
    }
}

pub const MP3_LAME_FIXTURE: CodecFixture = CodecFixture {
    name: "mp3_lame_fixture",
    mime_type: "audio/mpeg",
    expected_frames: 14400,
    expected_ch0_rms: 0.335869,
    hex: concat!(
        "49443304000000000022545353450000000e0000034c61766636332e312e3130320000000000000000000000fffb54c0",
        "0000000000000000000000000000000000496e666f0000000f0000000e00000b40002222222222222233333333333333",
        "44444444444444555555555555556666666666666677777777777777888888888888889999999999999999aaaaaaaaaa",
        "aaaabbbbbbbbbbbbbbccccccccccccccddddddddddddddeeeeeeeeeeeeeeffffffffffffff000000004c61766336332e",
        "312e0000000000000000000000002404800000000000000b40fe658ef6000000000000000000000000000000fffb54c4",
        "00000960413e559300015c102bf734d00207eac3a6738dd34c54e6331e3b383fbe3e2e378840f69690e8ae98eb1d9dbb",
        "f0f8000000000000010422ecf264c1f0fa810040e560f9fca1c94e80ff47bfa3dfd1effe1807df581031a01f00002c90",
        "06040201006040280004f631af1c131b15eb311343a0ca8790f871ff37ea8d2a88a7c0bc020a0227c2d23b861bf09f0e",
        "d185fc4b4921ec388c7ff1ea3d4c8bc5e31fca8481a12ff0903425097f834250903425000000101089218086fffb54c4",
        "04820a6423139df10000f4042295dfec480591827a0e7182d207e984c412c98ce4f2a9d1af02119b0e39318a3e1d9183",
        "1a054980d6075983100ac98234089982100128400eafed25a63673eba2cfee7d5fdbff47e9e9effe8ffdd5850832487f",
        "33248a34f8d13995cc31c78b113ea80e1631f481bf3099405e3fc5232e92316973339236240080586aa8afd0cebf6fff",
        "ffe9ecffffaffff4aa346bf8c41ab301402f8304446af30e0a7a63737b28131030722306ac3133ad6e0e44cefffb54c4",
        "118209b4250c0e7f8080fa846295dff0483a298ce34403d7840695eb7247396c2d4dd376d7ff4a76fa2939f5277d8bec",
        "ffc53453ce7a517b3a98af714f831ec4a330827352c0407a1063c280de7ee88144642580ae614e00f47355899c56a624",
        "520553a384751292dcdb1fa63ffd5f77f468fddfb6bffffffefaea010db12935bef8c0c40bfcc1391aa8c3949e54de38",
        "c990c3c41c24c0a50b88d1f5f372944e5c1938a8e0f58141654ade9351e02ac45ce75157a3d09d96e6ef7756fffb54c4",
        "20820a38250c2e7f8090fb842295dff0489dd62f9df4db6c5d5451ddd4829934f6ac8130289d32943f34b8b8397dd731",
        "c70b563e9b0e7b31f7022030a2c11d3a43b8d34c0335a84c8494333900200f0c5704cd7c87fffdbe8ff4ffecffffeeff",
        "65000000ae389a0da462c8d063012e645a086834a661919c3c6d2aa3fe61b484d4607401c264e806441a6a25469c6270",
        "e1a34352db4e16726c1e8a1972b67d9fddffe1efdbe8fb3fff502060d89e64c1a469eb567467c863d7aec27ffffb54c4",
        "2d820914211baeff624112046205dff0487ebb9464458892616f040479bb39badea6ce5c1a85466f22483898e3cb2d86",
        "3ef7f6ffc66afbe7076aabfebfff6fffed95f52a00003d34e041232e174cf27435d30ced7bc31130ab338f10da2312d8",
        "1c3305840881fe83900d54d36738ef1c160b2e0df7277f6f5fd55569d3ffeaffffaffd1fbc0da5f6f5c6d810840849cc",
        "3968d07b4c3e97d0e2d1e74c470400c15c194eed0da48db0c05209a4c5c0664fc47720a6c8f5603fb36ff7fdfffb54c4",
        "3c0208181f1b4e7f4240f403a53dbf644c3f4abb7ff52a32346e33286f351c9839d94d31d648283f1aca653205413030",
        "9f800d3899dcc92a110a70c3499321914bc511ac2df92fffffffe8edffffaffff49a49da64dbe180001519808c2f5182",
        "8719a9951f66a18336326981d01551be6d66ed489c58586f70587bd49920c7e417c10ffd8cff19abd2fa7fbfdfff77ad",
        "dba9cafee495bffd1531b0350e5e8d440d0e8131cc7781478fd6a1a4cc83e0438c29f02dce7cc83402f0c7eafffb54c4",
        "5283c74421140eff82411d0461c1cff010730a270c42464ab8e5704ff67ffffffff67fffd5ffff60024fca5031a920c6",
        "07531fb50cf5f1318dbe83d77f2f31ab20a30560c7044a0ea071411be160fb64c2a74d77a6bab6b757faebffebbffd5f",
        "fdbfffe931240132b8743525113a529831f04fcb3fe754243225c2ef30b401763bbc94d7edf3492d0ccea534d1241c20",
        "7fe9330c7c7ffffffffbb5ffffffffdb59970365374dcf28305201eb3096c43c31bd99513e5ea03c31e6045ffffb54c4",
        "6702073421140eff8240f183e3f1cf684c308bc19835119cc765835021cd468e38410020b2e34b6d39b76a77b35faaed",
        "5d1985f6ffb7ffeb67f47eca1500000059bea8010080c525f337320dfbe530c78ba436810edb30de8212304940eb3a29",
        "635c5a3553d3403236b0c1a0b960386e478cf67bfdfafeea3f7f77d5ffdffffea32bca23390c1358d2a3a7a8f31f14f8",
        "23ffad3c13221c28c30a500bb3828c4c369731fa88ca8a334b92c1c227f69b1fd7eceafffffffffffffff7d2fffb54c4",
        "8182079423120eff82411a846215cff010000002034e34a2000c0d20283035f32cf630bf62f36cb7e630db10b3042066",
        "3a73364f03700eac5d56397f8ff7d392bbfedd9e9a7fffff4817c95c60a24c8854cfc30dc84cfc4e0c2f0075cd8ae097",
        "0c33e0094c0f7000cf22a328d046c465603054322b354686392d5abb7d2dedfff4ffecffffeefa6a00006c61950c6927",
        "8c483f4c39700c46fe4c0df5f20c82f7934c0d310d0c01b06ecddb68e29003d7c24e44fbca149f2a3bdd1d4cfffb54c4",
        "950348701f1d8e7f6260ed846241dff04890d475fb3fdbefa91d56a7fedffc57fff41516840c5f068cb2058d3b1f4e72",
        "560c75721ecfc492b58c81b0684c29803b0e8edf347b04caca4317a64c8c452f044ea03867d2dff67dbb2cd39aeca3ff",
        "fe9eaffffb6a0022c1813c0181811c0a5181c00ae9851616f98dfedd89bcc8f0b1979c34e18a9c1fb183c40311807409",
        "11834c0b318204075181e800a0400c8fe52d3f44fdd23fffb7ff7fd7f400001220c8885604165ac5401a0184fffb54c4",
        "ab0206f42129adfb2260fa83a475bfe84c02c99ebbb9816199aa54e98b44d1a0d7619fc20d535ec5f941b4e0e9874110",
        "286884983405b9062c088615009a7002c1b6ff5059b0b400b44ed4c30a06370b83ffc38f13605ce0d820bfa6b7558596",
        "6c36cb8662c1faafdaa3420e5f2f8e02e7fbecdd027d34c9c2e1a13fff87c100187c10ed7ff979c2f39ffffffff2f510",
        "0a94599012882014d09409001001001035269e81d114491244924808041541414120a0a0a0a14141414120a0fffb54c4",
        "c50208a425152eff62410c842299dff048a0a0a14141414120a0a0a0b0828685048282828285050505150505054c414d",
        "45342e305555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
        "555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
        "5555555555555555555555555555555555555555555555555555555555555555555555555555555555555555fffb54c4",
        "d60008e42514b5f00002311e27f73b000255555555555555555555555555555555555555555555555555555555555555",
        "555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
        "555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
        "5555555555555555555555555555555555555555555555555555555555555555555555555555555555555555fffb54c4",
        "c183c9202d5b3cc300380000348000000455555555555555555555555555555555555555555555555555555555555555",
        "555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
        "555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
        "5555555555555555555555555555555555555555555555555555555555555555555555555555555555555555",
    ),
};

pub const M4A_AAC_FIXTURE: CodecFixture = CodecFixture {
    name: "m4a_aac_fixture",
    mime_type: "audio/mp4",
    // symphonia-format-isomp4 0.5.5 emits raw 1024-sample AAC-LC frames (16 * 1024 = 16384)
    // without applying MP4 `elst` edit-list priming/padding trim.
    expected_frames: 16384,
    expected_ch0_rms: 0.330459,
    hex: concat!(
        "0000001c667479704d344120000002004d34412069736f6d69736f32000000086672656500000a936d646174dc004c61",
        "766336332e312e313032000244a95ca8f0520ea98cf1aae25ddde15aababa944a6df5224004a2d7235e3127cc2336192",
        "8d3c8d1a44a6ca233f184a84521aedb6039fc1a6f090e7647091a4e5ccadb78976a73b008909671b2a928a2e55358c7c",
        "9a1bb838f484803a94b9085ed3f0de0bdd5dd3c95cc3c4b70ecacc39ab09b6ac9a7b64e92d538b62b97b39d0b39d0b13",
        "8edb76ade73ad673ab8d8ac35a9db5673a16271d8dc55c6cd699ea58e8da68da69da68dad3ec752b6a56cfaa94bf3586",
        "530ca554d9d15a8ad459d363331998ccc68ad456a2b514a8b1998ccc6263452a2b578a24a24a25f25f24a24a78a78a78",
        "a25f25f0be494f14f0a28a28a28a28b8014498dad14dd66a27166a312d1933dbcf1c69b5a9abd7fe9f5f7f305eb57fff",
        "77e3f5e82f5abfffadfe3f5e10bd6ac6d4ecd581f4bcf3cf6b2d967b8517bfd951c66f44b702798d32d4e24f35a67d4e",
        "e9b3554a5dbaff93f19f94e89bd7824242426f6612121271dc2424242665bbb8484848484bbbb8484848484cceee1212",
        "129426699ddddf5cf5a2c5aa4fe6dbb1a6b9272c11c4b6b4c3404dc4cf52bf41256ad949430b86384d24ceccec5f2f97",
        "cbe4f3df2f945101f2f97cb890007cbe5f2e310007cbe5f2f9444c03e5f2f94dc622000165cfd713dd62eeb16a996996",
        "890909090909090909090909090909090909e0011ef52d64cd11074243d08ade35f6fe9faddf9d75fdba9a9a6aed6f3d",
        "79bbbbeae37abdaa6852df5ec4b316ce83c46b50697c7c09483ebdebdc5dc5d8b77966ac295a23a478d78b7dc1fe3e00",
        "f7f703e3e00f7f72193e1b1efee40ff060070f830740d1083f07c35a2107aeb0bcf083fe9fa1910dbda277f129885b02",
        "810915f21b851b56bb9089ed142ca05c013465fbef40e000f0352cf056521d83a150e8d43a130e8443a110bf4d7f6fff",
        "6ff7ff7fab712bdfe2e2677ed3150b7d55b2b559b94309d34f0f34867313cc1625d1f60f5ee8354be7bd1e25fd068f41",
        "5fa0afacafd3b34ec1414aa7968d33cb3e99f39e59f4d1a6797be5d92cf551520ce2828a92a704ab219ff36641fd1ea4",
        "0e5951a3958328f61c6554a0e07eaf380d52e3cad5299ae9bb1779728e5577454aa12040f61813da8e219e4ae8a8d20b",
        "69c294558233f3c09cdd494ac99c00f8352cf0b4368443a210e8849a112e859ebf8ffe9ff3fedfbed72f24931521ed45",
        "51c3de75957816d62b4d669754546f16775661c1c992f4cab56b2d4d9ccce9b3a6ce9b3999d36712512512512224a24a",
        "0944b44944be4a894855284ec896698e4d36132e6394e15cd34dfac564f9ac48a842964d44d48968ce411a05572a2e78",
        "c8c8b82da1cc04dc00f4352cd4c6368d83a160e8543a430e8c43a17aaffb7fc7efffdb5abd2b9b938a2d1eeccb955c65",
        "5625780d23c651191a95cf46c8b70e082940273ff291086797aa1a2cc762c2e1b0b5eaed13cbd3cb2146146146146146",
        "14614614462c87826a9ab1ddaeba773494dbceda6bbeeb2ba72a70ebaefae9b69dc75c577db7db6577c97b996b2bc8c8",
        "ee2a8ada791da0a4364296925b5fc4d48cf297b4f3cb412ea409b800f0352cd476522744a2d098b46efd7edffedfcfff",
        "3d67b4564934cbbd905ecf92955961736b1af32dc02977afba51974825109dfab685bb107a093ae51d051bc3dbc3db04",
        "e907b2eb2eb2eb2ebeeb2eb2e5b76ddd919dd65165b65d644b071645973db66fdb767becb96162f85b459122077488b6",
        "2e91ff69117c1ddd062ff8263103bb575991ba8facff680b892346e95d220e668e8203fe468e56f7f2bcb6f4cfdadb9b",
        "c7eae0c453758b9ef2b16c069162c3b383db9595d7438000e4352cf0b4468443a61168443a111bf8e7fa7fe3fd3fefed",
        "173248bc42101a25719ce9bab9438aa540b8e18eb980de4ba7ece55d41abbcc1c71005cc9f12de64f993e64f98590590",
        "590590590590590590590590d905b03238f69c0c0cd1878f1ee6c195860606241878f3618792064d34c93668262d3044",
        "6d13f0fd42342f8636b64044f2820a044994ad973800f4352cf0f42b0d45a250e8945a37ad7fd3ffc3fdbfebe7ca5cbc",
        "a975112b175323d32b2eab20661d6ce187711ee617945c32a17d73af739366f8ad73b36db373b36db373b36db373ab6d",
        "b435d9b9d16345be49449515f64a8b7de9c4c626d887de7e296029e398a79f22fbc5125bd19e7f63ff2814be76f5b1f5",
        "3b1cbd4fa2a47b0f532c92ee78ef5424519141d62628a92a51725c28a228a82c281c6b4b42a692050b4124c4da9c36dc",
        "2bb489ed3703aa558904df5a7ba55c117074a457b6449cd08a115c00f4352cf0844e850230787fc7fdbfd3febed57a92",
        "6733ac4ba3def64cdf9cc932f1436371ac654ee7eedd65c6dab8994b69b63fe495a791699a5472b26aaa72aa6951aaa3",
        "4a8d2a2d516994910909094bfd67b8d13a64a848480b424af3509db78895091369c2a261ba54991c8489e633ebaf80cf",
        "23a6bd8e0896bbb499052c9a2aa692a146321226906092a9a4b266b0ce341acd1962e0fa89c259406324aa6700f2352c",
        "f0621b290da25168547a120bd67f6ffd3efffe9f5fb7df8f1d7bdcf686fcf3d73addd07b64daeb6833eeea84d7dc876a",
        "33ec7d2f270fc0835637d0b25ab7e475f51e3f14304304bc18644f3cf3cf3db7f2bf95fbf9e57dd8db4dd7db7dd7dcc4",
        "6468b72c1dbb6eb0948d0cafbac83bacb6cace0c8c94948f8deeb060907929235cf9ef5858696bc315bc68e82a676364",
        "bdee4d9585a97bd9e6e3eb8e9a994b384799fb77e1205b55e85e355754d20989a9b593716aad1b8f08193ae098956280",
        "4c16a512774e2306e000ea352cec84468851a1143f3bfd3ffecffb7fef72aee73e794890ff955aa737c6b9894040371b",
        "4467185b6a18f0510fded6a47cd163864f19e59cf9e59e59e59e59e59ceb0b19e59ce0606068c0ea8b2328181d5ba2c0",
        "ed46060606440d199cd055a909549f3d6aa1d2b324f4d48bd2241067124aa80c73129d09e652b34cb055540f690ac044",
        "5e12cea8318a5904b800f83529685813234681d3a8748de7fe3ffa7fedfeffe375c77732bcf59571758f614e329798bc",
        "162b8d5b49f1fba45a5b9eedec5e1f9c4bbc132eea5add1e8b4775fe6ff37f9bfcdfe6ff34d34d33ef166e3ac2e268e2",
        "5053e99ea9ea6968ce8aa7abbeaa259e4a309e5a2aa2ad12a29709f4cfa67a92a49689681ca545c9615061607110e3f9",
        "cdd93fa6b2e0e0826fd4700116552db4662a0b60c7dbff8ff9fae3355d4c5f3e7297530fb92492249160422442112290",
        "6b4835c41cd20c54c1269203e095b1b00010931884380428cd212629049880c1800f6e3773ff71f6b9318b0307cdd96d",
        "ecf9eb1f70f80eb1943e3b93c5ed7d5f8dd8d5a061a34ea9b458143b93939f9f8f5659e7d9e3e3d3352bb2cbcbe5ca0e",
        "ccfc73ce5128cb2cb29d0d73cf3ccc461e1e7e000006230fe0013c99a6cc5462ecd781e87aebefabd4ab97afffb5d7d7",
        "b6af8e26ac2b8154a39383599e0f4342a81ee99ff6f48877553a28b043555318981754cc62525a975552d33189289bb7",
        "7fe4fc674484dd70909093993b848484849c987f2fe5fcb6443f97f2fe5b00fe5fcbf97f2d9b0e3a1f4aba43dcacd0b1",
        "299aeb2a8d4a9bbf6da946efdc2a51851baf6f3af5c588c28dd1ba2eb5a0b16464d7c9796f66e9a64d191851ba774de6",
        "dcd79b78464d191851bfd7ce3cefa674fe9864d1934646f87f84f93f60f63f60142042042042edfdb3b7fa475feb9d7f",
        "ae70011881b4700000033a6d6f6f760000006c6d7668640000000000000000000000000000bb80000038400001000001",
        "000000000000000000000000010000000000000000000000000000000100000000000000000000000000004000000000",
        "000000000000000000000000000000000000000000000000000002000002657472616b0000005c746b68640000000300",
        "000000000000000000000100000000000038400000000000000000000000010100000000010000000000000000000000",
        "0000000001000000000000000000000000000040000000000000000000000000000024656474730000001c656c737400",
        "00000000000001000038400000040000010000000001dd6d646961000000206d64686400000000000000000000000000",
        "00bb8000003c4055c400000000002d68646c720000000000000000736f756e000000000000000000000000536f756e64",
        "48616e646c657200000001886d696e6600000010736d686400000000000000000000002464696e660000001c64726566",
        "00000000000000010000000c75726c20000000010000014c7374626c0000006a7374736400000000000000010000005a",
        "6d703461000000000000000100000000000000000001001000000000bb80000000000036657364730000000003808080",
        "25000100048080801740150000000001067b0001067b0580808005118856e50006808080010200000020737474730000",
        "0000000000020000000f0000040000000001000000400000001c73747363000000000000000100000001000000100000",
        "0001000000547374737a00000000000000000000001000000104000000f300000094000000b70000008a000000a30000",
        "00bc0000008e000000c6000000a1000000cd00000090000000920000009e000000d900000005000000147374636f0000",
        "0000000000010000002c0000001a7367706401000000726f6c6c0000000200000001ffff0000001c7362677000000000",
        "726f6c6c0000000100000010000000010000006175647461000000596d657461000000000000002168646c7200000000",
        "000000006d6469726170706c0000000000000000000000002c696c737400000024a9746f6f0000001c64617461000000",
        "01000000004c61766636332e312e313032",
    ),
};

pub const WEBM_OPUS_FIXTURE: CodecFixture = CodecFixture {
    name: "webm_opus_fixture",
    mime_type: "audio/webm",
    // WebM/MKV time_base is 1/1000 (ms). Decoder runs naturally to EOF without truncating ms as frames.
    expected_frames: 28800,
    expected_ch0_rms: 0.353407,
    hex: concat!(
        "1a45dfa39f4286810142f7810142f2810442f381084282847765626d4287810442858102185380670100000000000b6f",
        "114d9b74ba4dbb8b53ab841549a96653ac81a14dbb8b53ab841654ae6b53ac81d64dbb8c53ab841254c36753ac82014c",
        "4dbb8c53ab841c53bb6b53ac820b59ec0100000000000059000000000000000000000000000000000000000000000000",
        "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        "00000000000000000000000000000000001549a966b02ad7b1830f42404d808c4c61766636332e312e31303257418c4c",
        "61766636332e312e31303244898840830000000000001654ae6bf1ae0100000000000068d7810173c5880d73b963b56d",
        "b9569c810022b59c83756e648881008686415f4f50555356aa83632ea056bb8404c4b40083810223e3838401312d00e1",
        "919f8101b58840e77000000000006264811055ee810063a2934f707573486561640101380180bb00000000001254c367",
        "fb73739f63c08067c89945a387454e434f44455244878c4c61766636332e312e3130327373d663c08b63c5880d73b963",
        "b56db95667c8a145a387454e434f4445524487944c61766336332e312e313032206c69626f70757367c8a145a3884455",
        "524154494f4e44879330303a30303a30302e363038303030303030001f43b6754987e78100a3e18100008078833f2d56",
        "a3e1d80000084f877e9fc85264ba32f7c8e2766f90da29d08232ff83b4fd38939e4a64622e601623597031d42e4b7376",
        "f5adec984370bf5468e727c9ac5a0143dd60d76efeb467838c2fb39a074e0907f3c89480e5a5ea5ca3c78100158078ac",
        "31974192a267efcda057e2e56d45f31fe7c2466fe240ff706bdac47e67961836b54b518ea9a664e775d59ed03b73d66c",
        "417b9bd561c5bd399770b4dbb82725ec9da3c78100298078a14217bacd4d56e45983f6d0798807121eb4b4e455ca833b",
        "3e53bebef27ff052eb5f3705ddae9d64d367b6f284fd8326fd9fc4f3d0acaec9d0d192935547e91ebebda3ce81003d80",
        "78a142ec1059d260fbc59d70581553ac40afa85c54923c1b0dfbfb96d7307493879b66d84dfa4bd95e22c11b6aaafb62",
        "afdba757e8da5ae2325c208792fdaa9553f66a108f637c38d7bca3c48100518078a142ec09b420090297759509e1d40d",
        "cf027dd8ecc110a792e72cc0e9e0f212caf5c5f65288a06ae0b37116278ca9da13c2b38b04aab93a8dbbe13547d526bd",
        "a3c28100658078a142ec1059d266d14479244f2a54e9aefc57880337b53ba82d5ed65738cddf1f8ba4a5cee022516f4f",
        "e5d31726b7267df89bbc6d997905739cce0199bca3cb8100798078a142ec09b42008fff94092e0df306fefa23bdf70c5",
        "ced79f1fcaa4a49e5312cfc0b3f891ebcca534a463ecb7340f70efbefe67205dfcab9b2a92c7f4febb24d6e95b77ec25",
        "bca3c681008d8078a142ec1059d266d32e7bcdadf4db91497bd9c0c05f30866c41598d105f9e46b36bd748279d1392a5",
        "a5263151a10dcbf6d87912a4e2777e517c39135547e91ebebda3c98100a18078a142ec1059d25813d43ab1f63d16d1fd",
        "940530053a8cece405bf647bbfd8fe4be59f465ddd4a3634b8d6508ac3f6b405eba7044a616c634131920a22ce123d8d",
        "f09b25bca3ba8100b580489ffa8c1059d26102ba1e9d3f9d750c427a5d5dace2392a8174dcf69961e7feb6deead74f63",
        "c4b7796b35f8bca17aff0d2c9af719c0a3ba8100c980489eb22c104d00a21c5b0c3b3d003a4f9bab34934d2c22985640",
        "75d0d93c1aab442a3eaff0c631c47c5a9a3b1f863a50bd236da7b4f7a3bc8100dd80489eb22c09b42008fff937e57f36",
        "250e43c04fd9ac4860c0a6bab390c9b439aab4216d35f1b210a986b76114283194db68e674ea9dc42120a3bb8100f180",
        "489eb22c09b4200ed32f2ac7908ec034b6bf5058852959512802620c7f1faa2bb544c226531998bdef0b99d895206097",
        "cdfd0004a897b8a3b681010580489eb22c1059d261400d5185558287779a8936989482434dc67d4efcd01bdd04566532",
        "7224934e863d1ebc05d48581d19945a3b581011980489eb22c09b420089e023e9c01d9c01a7ec37aa19df85f22aacded",
        "cd511ea8290284fe4c0e98f4ffdec26ee44b4cf66680a3b681012d80489eb22c1059d266d144909d12e64287cf09fb66",
        "af323ad9fc9a3aac2edfde8bb0026149e6b099bac89fc0f3cfd9ab9f3450a3b581014180489eb22c09b420093ff80882",
        "03cc3ca02be0af6cb5ebf9a1798d51627168af75db670cee092ddd1da02b9426143a9132aca3da81015580489eb22c09",
        "b4200ed12dd33ca90de8bbc9755705b222221a140fd7db6861415cdc523728b511f7bd05a27a63b6f792fd5eb0eb3ba3",
        "50263c66fba9e6d653f4b8b81b83b8c63fba9f636281537b4b19fb331d83e108c2a3d581016980b8ab06e144ca150531",
        "743551e262ee3095761107711f54afefa22fd812164e5301c7170a835eab384be232469002c1ba60a832c159f07bb270",
        "3bacff27ed012f8e59c5525c2cd647d4e0dd98fa3de729eea3d581017d80b8b04e9be440ce275bbc627de56ab9b3998e",
        "1de22b348db04bd72de7931c91ed5eb7e7c433ea12b112b67a800449291a22678533b38d8fd9447a5d3e66415279ea16",
        "6b3f55c0d74556ccc8cb5267a3d9eea3d381019180b8adb2f068e74cedc845028aae8d00da0283d2bf9df4205f0ad979",
        "2284f8b698c4071e76835310e84bfa307751877ee75b0f3691ff471b73be95880d165a42093d2cb03ff1bd22a4a62686",
        "48c5e7eea3d58101a580b8acacccbd8039e0df994ce7dae375fdf1f9ced83cc537bc92ae412b09c4342bdfd21b0327d0",
        "3807ef63bf7bd4c7373a8d1a14adf271b847150cabcb75f7973b9a380b59627d443057e5c4a80708bd73eea3d48101b9",
        "80b8ad7f0091609a661030b8eb7ae945aa40af01d3e7e2657304b11bba62c8ba07731066d9fa708e28f4a43ed137bc13",
        "dbdcb9e2369f7cc846cbb8ddbe8d3c3f6ceda2328b9db9e93159db8db64d1f2beea3d58101cd80b8ab261d477fa6420f",
        "da5b4ff7b00fc9672c1218828792fab2289822e758eba0e4a2731ab04db2ac2c1356a43b77c3d29ebed8a7cdd9fbf2bc",
        "31b3731762f2f224997ea381bee2ab99e2486b83251e8feea3d68101e180b8acacdd2d74e5a0cb2fb4adf6a77051c333",
        "440a11f8190101a9aa290a956a9aec8a113122ea7685ce3df6166f308bd7295bc299db0c9dfb295185d3e66415279ea8",
        "aeb3a3cd344daab64822b404e8babbeea3d68101f580b8adb2f06a333531f882638315d8906d112758b94ec3ff596483",
        "9c475dbe341fffaca35cd5282a18c6720f895a3eb20695851827cda47fd1c766cc695881366d0af50f0da581ff8de915",
        "25370b0c918b67eea3d781020980b8acacccbd803b533b83c50b9bcd624892661bfd5d98ed7259fdc65f15f6413a846f",
        "8fb72f94897f7f17f791c2ef4486e59dfd598460a56f938dc23de0859c5bafbcab4e6b59627d4f35b6e5c4a80708bd73",
        "eea3d781021d80b8ad7f0091715384d516a458b946591d91d8e90502611aa1441ce4449fb2e1eba2138b21e059bf6e00",
        "0de9382e73a7f783d856e5ccf4ecfbe644a20e6376fb4693e60ddb46f68b9df6a9314fdb8db6511f2beea3d881023180",
        "b8ab261d477fb9d1645df050c241876269df4c422bff50e299942d61097dcf5e438ebbc34e94d561532ff2e1d091a4f8",
        "4b2e0c67486adc33fdc02f0d2e6f1df657537064cbe7f79d3dc56ccae2488b83251e8feea3da81024580b8acacdd2d74",
        "e5a0cb2fb4adf6a77050b85bb96bd1a612a39575262177b69a89711d57bc7d7a3289e012cf9025acc896c758695c4ebe",
        "acaccb818fa22667791c2224b399b9924951beb818fcc11d4822b404e8babbeea04086a1fa81025900f8b54634aefbdd",
        "9e1eecde5a3efabc2325659dc5acc46fb8e9ab8d3fbc1535e669660024c30a9fc7e44eadfc0cb4d5670228b9a0471fb6",
        "dd14d8ac0f4b5fde2a2027f95c2880e946b6b20609c53e4f875e7a3a211dc2fbe442929ebee8e14dfc9e0ecda53dcede",
        "481dc91a5fa632bc44126b1a32b0ac9b810775a28400cdfe601c53bb6b91bb8fb38100b78af78101f18201ccf08103",
    ),
};

// The first second has a 300 Hz tone. The last 0.65 s has a 1200 Hz tone.
//
// ```sh
// ffmpeg -f lavfi -i "aevalsrc=0.5*sin(2*PI*if(lt(t\,1)\,300\,1200)*t):s=48000:d=1.65" \
//   -c:a libopus -application lowdelay -b:a 6k -vbr constrained -frame_duration 60 \
//   -cluster_time_limit 500 -fflags +bitexact -flags:a +bitexact two-tone.webm
// xxd -p -c 48 two-tone.webm
// ```
pub fn webm_opus_two_tone_bytes() -> Vec<u8> {
    decode_hex(concat!(
        "1a45dfa39f4286810142f7810142f2810442f381084282847765626d4287810442858102185380670100000000000789",
        "114d9b74ba4dbb8b53ab841549a96653ac81a14dbb8b53ab841654ae6b53ac81c64dbb8c53ab841254c36753ac82013c",
        "4dbb8c53ab841c53bb6b53ac82073dec0100000000000059000000000000000000000000000000000000000000000000",
        "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        "00000000000000000000000000000000001549a966a02ad7b1830f42404d80844c6176665741844c6176664489884099",
        "d800000000001654ae6bf1ae0100000000000068d7810173c58800000000000000019c810022b59c83756e6488810086",
        "86415f4f50555356aa832625a056bb8404c4b40083810223e3838403938700e1919f8101b58840e77000000000006264",
        "812055ee810063a2934f707573486561640101780080bb00000000001254c367d17373ce63c08b63c588000000000000",
        "000167c89945a387454e434f44455244878c4c617663206c69626f70757367c8a145a3884455524154494f4e44879330",
        "303a30303a30312e363534303030303030001f43b6754193e78100a3b0810000809b037faf0d87ea51e865efb87d1dac",
        "f9c005f415fe5cc4f08b7f3fc41ba1c30c8ecb824788358952dfe60ba1a3b081003d809b03c2fa211032880ff2f22415",
        "450fa1c2fa190b7031d1f38df8dc5137a1c13e8a223cf73fc016dfafd8d3a1a3b0810079809b03c2fa1908536c17e6de",
        "a313e5d7a1c0e2eea07dff3d7c02257551d3a1c2fa1908536c17e6dea313e5d7a1a3b08100b5809b03c13e8a223cf73f",
        "c016dfafd8d3a1c2fa1908536c17e6dea313e5d7a1c13e8a223cf73fc016dfafd8d3a1a3b08100f1809b03c2fa190853",
        "6c17e6dea313e1d7a1c0e2eea07dff3d7c02257555d3a1c2fa1908536c17e6dea313e1d7a1a3b081012d809b03c13e8a",
        "223cf73fc016dfafdcd3a1c2fa1908536c17e6dea313e1d7a1c13e8a223cf73fc016dfafdcd3a1a3b0810169809b03c2",
        "fa1908536c17e6dea313e1d7a1c0e2eea07dff3d7c02257551d3a1c2fa1908536c17e6dea313e5d7a1a3b08101a5809b",
        "03c13e8a223cf73fc016dfafd8d3a1c2fa1908536c17e6dea313e5d7a1c13e8a223cf73fc016dfafd8d3a11f43b67541",
        "94e78201e1a3b0810000809b03c2fa1908536c17e6dea313e5d7a1c0e2eea07dff3d7c02257551d3a1c2fa1908536c17",
        "e6dea313e1d7a1a3b081003c809b03c13e8a223cf73fc016dfafdcd3a1c2fa1908536c17e6dea313e1d7a1c13e8a223c",
        "f73fc016dfafdcd3a1a3b0810078809b03c2fa1908536c17e6dea313e1d7a1c0e2eea07dff3d7c02257555d3a1c2fa19",
        "08536c17e6dea313e1d7a1a3b08100b4809b03c13e8a223cf73fc016dfafd8d3a1c2fa1908536c17e6dea313e5d7a1c1",
        "3e8a223cf73fc016dfafd8d3a1a3b08100f0809b03c2fa1908536c17e6dea313e5d7a1c0e2eea07dff3d7c02257551d3",
        "a1c2fa1908536c17e6dea313e5d7a1a3b081012c809b03c13e8a223cf73fc016dfafd8d3a1c2fa1908536c17e6dea313",
        "e1d7a1c13e8a223cf73fc016dfafdcd3a1a3b0810168809b03c2fa1908536c17e6dea313e1d7a1c0e2eea07dff3d7c02",
        "257555d3a1c2fa1908536c17e6dea313e1d7a1a3b08101a4809b03c13e8a223cf73fc016dfafdcd3a1c2fa1908536c17",
        "e6dea313e1d7a1c13e8a223cf73fc016dfafd8d3a11f43b6754194e78203c1a3b0810000809b03c2fa1908536c17e6de",
        "a313e5d7a1c0e2eea07dff3d7c02257551d3a19ff452728dac5663b63f97b933a9a3b081003c809b0395fa8b589c1f1b",
        "4c19a682ae80e99a9ea71dcde14d97ca32e24a01e99c2fc7eec7e7a8bb9033b9c902e9a3b0810078809b039ce1e4495e",
        "a8e521bebf9c3565e99c3286db910350b49ab3d03911e99c326b5620f9d8dae69c1fc911e9a3b08100b4809b039c326b",
        "eb4a28c59bc12eb040d8e99c3286d5b572c7a67273d03991e99c326b5aebadddeaa4b80ee511e9a3b08100f0809b039c",
        "d49b59cc555346a47ff70a31e99c3286db91034fdab7b3d03958e99c326b5620f9d8301d681fc911e9a3b081012c809b",
        "039cd49b5d13e1f276fba3f50131e99c3286d5b572c6deb7b3d03999e99c326b5aebadddeaa4b80ee550e9a3b0810168",
        "809b039cd49b59cc555346a47ff70a31e99c3286db91034fdab7b3d03911e99c326b5620f9d8301d681fc919e9a3b081",
        "01a4809b039cd49b5d13e1f276fba3f50130e99c3286d5b572c6deb7b3d039d1e99c326b5aebadddeaa4b80ee519e91f",
        "43b67540d8e78205a1a3b0810000809b039cd49b59cc555346a47ff70a31e99c3286db91034fdab7b3d03910e99c326b",
        "5620f9d8301d681fc951e9a3b081003c809b039cd49b5d13e1f276fba3f50139e99c3286d5b572c6deb7b3d03991e99c",
        "326b5aebadddeaa4b80ee510e9a3b0810078809b039cd49b59cc555346a47ff70a39e99c3286db91034fdab7b3d03951",
        "e99c326b5620f9d8301d681fc911e9a0bca1b08100b4009b039cd49b5d13e1f276fba3f50130e99fb94a4b76b909d485",
        "734deaa2897875b264c9ea7683d4348750b4009b812175a28401a39de01c53bb6bc7bb8fb38100b78af78101f1820192",
        "f08103bb90b38201e1b78af78101f182032bf08104bb90b38203c1b78af78101f18204c5f08104bb90b38205a1b78af7",
        "8101f182065ff08104",
    ))
}
