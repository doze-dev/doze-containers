//! RFC 7541, Appendix C: each example's encoded bytes, the header list it decodes to and the dynamic table's size
//! after it. Taken from the RFC's text.

pub struct Example {
    pub name: &'static str,
    pub hex: &'static str,
    pub fields: &'static [(&'static str, &'static str)],
    pub table_size: usize,
}

pub const EXAMPLES: &[Example] = &[
    Example {
        name: "c2_1",
        hex: "400a637573746f6d2d6b65790d637573746f6d2d686561646572",
        fields: &[("custom-key", "custom-header")],
        table_size: 55,
    },
    Example {
        name: "c2_2",
        hex: "040c2f73616d706c652f70617468",
        fields: &[(":path", "/sample/path")],
        table_size: 0,
    },
    Example {
        name: "c2_3",
        hex: "100870617373776f726406736563726574",
        fields: &[("password", "secret")],
        table_size: 0,
    },
    Example {
        name: "c2_4",
        hex: "82",
        fields: &[(":method", "GET")],
        table_size: 0,
    },
    Example {
        name: "c3_1",
        hex: "828684410f7777772e6578616d706c652e636f6d",
        fields: &[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
        ],
        table_size: 57,
    },
    Example {
        name: "c3_2",
        hex: "828684be58086e6f2d6361636865",
        fields: &[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
            ("cache-control", "no-cache"),
        ],
        table_size: 110,
    },
    Example {
        name: "c3_3",
        hex: "828785bf400a637573746f6d2d6b65790c637573746f6d2d76616c7565",
        fields: &[
            (":method", "GET"),
            (":scheme", "https"),
            (":path", "/index.html"),
            (":authority", "www.example.com"),
            ("custom-key", "custom-value"),
        ],
        table_size: 164,
    },
    Example {
        name: "c4_1",
        hex: "828684418cf1e3c2e5f23a6ba0ab90f4ff",
        fields: &[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
        ],
        table_size: 57,
    },
    Example {
        name: "c4_2",
        hex: "828684be5886a8eb10649cbf",
        fields: &[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/"),
            (":authority", "www.example.com"),
            ("cache-control", "no-cache"),
        ],
        table_size: 110,
    },
    Example {
        name: "c4_3",
        hex: "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf",
        fields: &[
            (":method", "GET"),
            (":scheme", "https"),
            (":path", "/index.html"),
            (":authority", "www.example.com"),
            ("custom-key", "custom-value"),
        ],
        table_size: 164,
    },
    Example {
        name: "c5_1",
        hex: "4803333032580770726976617465611d4d6f6e2c203231204f637420323031332032303a31333a323120474d546e1768747470733a2f2f7777772e6578616d706c652e636f6d",
        fields: &[
            (":status", "302"),
            ("cache-control", "private"),
            ("date", "Mon, 21 Oct 2013 20:13:21 GMT"),
            ("location", "https://www.example.com"),
        ],
        table_size: 222,
    },
    Example {
        name: "c5_2",
        hex: "4803333037c1c0bf",
        fields: &[
            (":status", "307"),
            ("cache-control", "private"),
            ("date", "Mon, 21 Oct 2013 20:13:21 GMT"),
            ("location", "https://www.example.com"),
        ],
        table_size: 222,
    },
    Example {
        name: "c5_3",
        hex: "88c1611d4d6f6e2c203231204f637420323031332032303a31333a323220474d54c05a04677a69707738666f6f3d4153444a4b48514b425a584f5157454f50495541585157454f49553b206d61782d6167653d333630303b2076657273696f6e3d31",
        fields: &[
            (":status", "200"),
            ("cache-control", "private"),
            ("date", "Mon, 21 Oct 2013 20:13:22 GMT"),
            ("location", "https://www.example.com"),
            ("content-encoding", "gzip"),
            (
                "set-cookie",
                "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1",
            ),
        ],
        table_size: 215,
    },
    Example {
        name: "c6_1",
        hex: "488264025885aec3771a4b6196d07abe941054d444a8200595040b8166e082a62d1bff6e919d29ad171863c78f0b97c8e9ae82ae43d3",
        fields: &[
            (":status", "302"),
            ("cache-control", "private"),
            ("date", "Mon, 21 Oct 2013 20:13:21 GMT"),
            ("location", "https://www.example.com"),
        ],
        table_size: 222,
    },
    Example {
        name: "c6_2",
        hex: "4883640effc1c0bf",
        fields: &[
            (":status", "307"),
            ("cache-control", "private"),
            ("date", "Mon, 21 Oct 2013 20:13:21 GMT"),
            ("location", "https://www.example.com"),
        ],
        table_size: 222,
    },
    Example {
        name: "c6_3",
        hex: "88c16196d07abe941054d444a8200595040b8166e084a62d1bffc05a839bd9ab77ad94e7821dd7f2e6c7b335dfdfcd5b3960d5af27087f3672c1ab270fb5291f9587316065c003ed4ee5b1063d5007",
        fields: &[
            (":status", "200"),
            ("cache-control", "private"),
            ("date", "Mon, 21 Oct 2013 20:13:22 GMT"),
            ("location", "https://www.example.com"),
            ("content-encoding", "gzip"),
            (
                "set-cookie",
                "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1",
            ),
        ],
        table_size: 215,
    },
];
