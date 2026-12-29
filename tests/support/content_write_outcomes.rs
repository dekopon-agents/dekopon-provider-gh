pub struct Case {
    pub http_status: u16,
    pub exit_status: u8,
    pub stderr: &'static str,
}

pub const UNKNOWN_STDERR: &str =
    "write outcome is unknown, read state first (endpoint returned an invalid resource)\n";

pub const CASES: [Case; 13] = [
    Case {
        http_status: 409,
        exit_status: 4,
        stderr: "HTTP 409: GitHub refused the file write; nothing was written. GitHub gave no reason.\n",
    },
    Case {
        http_status: 403,
        exit_status: 3,
        stderr: "HTTP 403: GitHub refused this call. GitHub gave no reason.\n",
    },
    Case {
        http_status: 404,
        exit_status: 3,
        stderr: "HTTP 404: not found, or not visible to this credential; GitHub gave no reason.\n",
    },
    Case {
        http_status: 422,
        exit_status: 3,
        stderr: "HTTP 422: endpoint refused the request as invalid; GitHub gave no reason.\n",
    },
    Case {
        http_status: 408,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 408)\n",
    },
    Case {
        http_status: 499,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 499)\n",
    },
    Case {
        http_status: 500,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 500)\n",
    },
    Case {
        http_status: 502,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 502)\n",
    },
    Case {
        http_status: 503,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 503)\n",
    },
    Case {
        http_status: 504,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 504)\n",
    },
    Case {
        http_status: 202,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 202)\n",
    },
    Case {
        http_status: 302,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (HTTP 302)\n",
    },
    Case {
        http_status: 0,
        exit_status: 5,
        stderr: "write outcome is unknown, read state first (protocol)\n",
    },
];

pub fn unreadable_replies() -> [String; 3] {
    [
        "{}".into(),
        "{".into(),
        serde_json::json!({"content":{"path":"config/mutable/other.yaml","type":"file","sha":"b".repeat(40)},"commit":{"sha":"c".repeat(40)}}).to_string(),
    ]
}
