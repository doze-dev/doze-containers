//! The image somebody meant by a name Docker Hub does not have: from a short list of images people name every day.
//! Nothing is asked for it, so it is never more than a guess, and it is said as one.

/// Images by the name to write. One that lives under somebody's name is found by its last part too: that part alone
/// is how it is often typed.
const KNOWN: &[&str] = &[
    "adminer",
    "alpine",
    "apache/kafka",
    "axllent/mailpit",
    "busybox",
    "caddy",
    "cassandra",
    "clickhouse",
    "cockroachdb/cockroach",
    "couchdb",
    "debian",
    "eclipse-temurin",
    "elasticsearch",
    "golang",
    "grafana/grafana",
    "haproxy",
    "hashicorp/consul",
    "hashicorp/vault",
    "httpd",
    "influxdb",
    "kibana",
    "localstack/localstack",
    "mailhog/mailhog",
    "mariadb",
    "memcached",
    "minio/minio",
    "mongo",
    "mysql",
    "nats",
    "neo4j",
    "nginx",
    "node",
    "ollama/ollama",
    "opensearchproject/opensearch",
    "pgvector/pgvector",
    "php",
    "postgis/postgis",
    "postgres",
    "prom/prometheus",
    "python",
    "qdrant/qdrant",
    "rabbitmq",
    "redis",
    "ruby",
    "rust",
    "traefik",
    "ubuntu",
    "valkey/valkey",
    "wordpress",
];

/// Other names of the same things, which are no images.
const ALSO: &[(&str, &str)] = &[
    ("elastic", "elasticsearch"),
    ("go", "golang"),
    ("java", "eclipse-temurin"),
    ("mongodb", "mongo"),
    ("nodejs", "node"),
    ("pg", "postgres"),
    ("postgresql", "postgres"),
];

/// Whether `name` is an official image of the list: Docker Hub has it, whatever it answers.
pub(super) fn is_known(name: &str) -> bool {
    KNOWN.contains(&name)
}

/// The image `name` (as a person writes it, without its version) was most likely meant to be.
pub(super) fn meant(name: &str) -> Option<&'static str> {
    if let Some((_, image)) = ALSO.iter().find(|(also, _)| *also == name) {
        return Some(image);
    }
    // One slip in a short name, two in a longer one: `node` and `nats` are not each other's slips.
    let most = if name.chars().count() < 6 { 1 } else { 2 };
    let near = KNOWN.iter().filter(|known| **known != name).map(|known| {
        let short = known.rsplit('/').next().unwrap_or(known);
        let typed = if name.contains('/') { known } else { short };
        (slips(name, typed), *known)
    });
    // Of two as near, the official one: `postgrs` is postgres before it is postgis.
    let (slips, image) = near.min_by_key(|(slips, known)| (*slips, known.contains('/')))?;
    (slips <= most).then_some(image)
}

/// How many letters were left out, put in, mistaken or swapped with the next one to make `a` of `b`.
fn slips(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut before: Vec<usize> = Vec::new();
    let mut above: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let at = |row: &[usize], j: usize| row.get(j).copied().unwrap_or(usize::MAX - 1);
            let mut least = (at(&above, j) + usize::from(ca != cb))
                .min(at(&above, j + 1) + 1)
                .min(at(&row, j) + 1);
            if i > 0 && j > 0 && a.get(i - 1) == Some(cb) && b.get(j - 1) == Some(ca) {
                least = least.min(at(&before, j - 1) + 1);
            }
            row.push(least);
        }
        before = std::mem::replace(&mut above, row);
    }
    above.last().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slip_finds_the_image_and_a_strangers_name_finds_none() {
        for (typed, image) in [
            ("postgrs", Some("postgres")),
            ("postgresql", Some("postgres")),
            ("reddis", Some("redis")),
            ("ngnix", Some("nginx")),
            ("msyql", Some("mysql")),
            ("mongodb", Some("mongo")),
            ("valkey", Some("valkey/valkey")),
            ("mailpit", Some("axllent/mailpit")),
            ("localstak/localstack", Some("localstack/localstack")),
            ("billing", None),
            ("team/app", None),
            ("app", None),
            ("web", None),
            ("api", None),
            ("noda", Some("node")),
        ] {
            assert_eq!(meant(typed), image, "{typed}");
        }
        assert_eq!(slips("kitten", "sitting"), 3);
        assert_eq!(slips("", "ab"), 2);
    }
}
