//! Public legacy-web bootstrap. Never send credentials to asset hosts.
use crate::{api::Captured, signing::Signer};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
const BASE: &str = "https://abs.twimg.com/responsive-web/client-web/";

pub fn fetch(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let allowed = url == "https://x.com/i/embed"
        || url.strip_prefix(BASE).is_some_and(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
        });
    if !allowed {
        return Err("Refused an unexpected bootstrap host/path.".into());
    }
    let mut r = agent
        .get(url)
        .call()
        .map_err(|_| "Public X bootstrap failed (network/TLS/timeout).")?;
    if r.status().as_u16() != 200 {
        return Err(format!(
            "Public X bootstrap returned HTTP {}. No redirect followed.",
            r.status().as_u16()
        ));
    }
    let bytes = r
        .body_mut()
        .with_config()
        .limit(8 << 20)
        .read_to_vec()
        .map_err(|_| "Public X asset unreadable or too large.")?;
    String::from_utf8(bytes).map_err(|_| "Public X asset is not UTF-8.".into())
}
pub fn assets(html: &str) -> BTreeMap<String, String> {
    let re = Regex::new(r#"(\d+):"([\w.~/-]+)""#).unwrap();
    let mut names = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    for c in re.captures_iter(html) {
        let v = &c[2];
        if [7, 16].contains(&v.len())
            && v.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            hashes.insert(c[1].to_string(), v.to_string());
        } else {
            names.insert(c[1].to_string(), v.to_string());
        }
    }
    let mut result = BTreeMap::new();
    for (id, hash) in hashes {
        if let Some(name) = names.get(&id)
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
        {
            result.insert(name.clone(), format!("{BASE}{name}.{hash}a.js"));
        }
    }
    let main =
        Regex::new(r#"https://abs\.twimg\.com/responsive-web/client-web/main\.[a-zA-Z0-9]+\.js"#)
            .unwrap();
    if let Some(m) = main.find(html) {
        result.insert("main".into(), m.as_str().into());
    }
    result
}
pub struct Bootstrap {
    pub signer: Signer,
    pub requests: BTreeMap<String, Captured>,
}
pub fn bootstrap(
    agent: &ureq::Agent,
    headers: &BTreeMap<String, String>,
    captured: &BTreeMap<String, Captured>,
) -> Result<Bootstrap, String> {
    let html = fetch(agent, "https://x.com/i/embed")?;
    let assets = assets(&html);
    let url = assets
        .get("ondemand.s")
        .ok_or("X signing asset was not found; bootstrap layout changed.")?;
    let signer = Signer::parse(&html, &fetch(agent, url)?)?;
    let start = html
        .split_once("window.__INITIAL_STATE__=")
        .ok_or("X initial state is missing.")?
        .1;
    let state: Value = serde_json::Deserializer::from_str(start)
        .into_iter::<Value>()
        .next()
        .ok_or("X initial state is missing.")?
        .map_err(|_| "X initial state is invalid.")?;
    let config = &state["featureSwitch"]["defaultConfig"];
    if config.as_object().is_none_or(|c| c.is_empty()) {
        return Err(
            "X feature configuration is missing or changed; no feature values were fabricated."
                .into(),
        );
    }
    let mut contracts = BTreeMap::new();
    let main = fetch(agent, assets.get("main").ok_or("X main bundle missing.")?)?;
    let mut headers = headers.clone();
    if !headers.contains_key("authorization") {
        let token = Regex::new(r#"[\"'](AAAAA[A-Za-z0-9%_-]{40,})[\"']"#).unwrap();
        let token = token
            .captures(&main)
            .ok_or("X public bearer token not found; import a HAR.")?;
        headers.insert("authorization".into(), format!("Bearer {}", &token[1]));
    }
    // Fixed legacy route names observed in TwitterInternalAPIDocument's ScriptLoadJson.json.
    for (name, url) in &assets {
        if name != "main"
            && name != "shared~bundle.Compose~bundle.HomeTimeline~bundle.LoggedInMain"
            && name != "shared~bundle.BookmarkFolders~bundle.Bookmarks~bundle.History"
            && name != "bundle.Conversation"
            && name != "bundle.UserProfile"
            && name != "shared~bundle.Conversation~bundle.Routes~bundle.UserProfile"
            && name
                != "shared~bundle.BookmarkFolders~bundle.Bookmarks~bundle.Communities~bundle.Conversation~bundle.Explore~bundle.F"
        {
            continue;
        }
        let script = if name == "main" {
            main.clone()
        } else {
            fetch(agent, url)?
        };
        parse_contracts(&script, config, &headers, captured, &mut contracts)?;
    }
    for (op, request) in captured {
        contracts
            .entry(op.clone())
            .or_insert_with(|| request.clone());
    }
    if contracts.is_empty() {
        return Err("No supported X contracts discovered. Import a recent legacy HAR.".into());
    }
    Ok(Bootstrap {
        signer,
        requests: contracts,
    })
}
fn parse_contracts(
    script: &str,
    config: &Value,
    headers: &BTreeMap<String, String>,
    captured: &BTreeMap<String, Captured>,
    out: &mut BTreeMap<String, Captured>,
) -> Result<(), String> {
    let re = Regex::new(r#"queryId:"([\w-]+)",operationName:"(HomeTimeline|HomeLatestTimeline|SearchTimeline|Bookmarks|UserByScreenName|UserTweets|UserTweetsAndReplies|UserMedia|TweetDetail)",operationType:"query",metadata:\{featureSwitches:(\[[^\]]*\]),fieldToggles:(\[[^\]]*\])"#).unwrap();
    for c in re.captures_iter(script) {
        let op = &c[2];
        if let Some(old) = captured.get(op) {
            out.insert(op.into(), old.clone());
            continue;
        }
        let flags: Vec<String> =
            serde_json::from_str(&c[3]).map_err(|_| "Invalid X feature metadata.")?;
        // Matches the current web client's strict boolean comparison, including absent flags.
        let enabled = |name: &str| config[name]["value"].as_bool() == Some(true);
        let features: serde_json::Map<String, Value> = flags
            .into_iter()
            .map(|flag| {
                let value = json!(enabled(&flag));
                (flag, value)
            })
            .collect();
        let variables = match op {
            "HomeTimeline" => {
                json!({"count":20,"includePromotedContent":true,"requestContext":"launch","withCommunity":enabled("c9s_enabled")})
            }
            "HomeLatestTimeline" => {
                json!({"count":20,"includePromotedContent":true,"requestContext":"launch","enableRanking":false})
            }
            "SearchTimeline" => {
                json!({"rawQuery":"","count":20,"product":"Latest","querySource":"typed_query","withGrokTranslatedBio":false,"withQuickPromoteEligibilityTweetFields":false})
            }
            "Bookmarks" => json!({"count":20,"includePromotedContent":true}),
            // Twikit client/gql.py tweet_detail(): query ID/features remain dynamically discovered.
            "TweetDetail" => json!({"focalTweetId":"","with_rux_injections":false,
                "includePromotedContent":true,"withCommunity":true,
                "withQuickPromoteEligibilityTweetFields":true,"withBirdwatchNotes":true,
                "withVoice":true,"withV2Timeline":true}),
            "UserByScreenName" => {
                json!({"screen_name":"","withGrokTranslatedBio":enabled("responsive_web_grok_bio_auto_translation_is_enabled")})
            }
            // Twikit c3b7220 client/gql.py::_get_user_tweets; IDs/features stay discovered.
            "UserTweetsAndReplies" | "UserMedia" => {
                json!({"userId":"","count":40,"includePromotedContent":true,
                    "withQuickPromoteEligibilityTweetFields":true,"withVoice":true,"withV2Timeline":true})
            }
            _ => {
                json!({"userId":"","count":40,"includePromotedContent":true,"withQuickPromoteEligibilityTweetFields":true,"withVoice":enabled("voice_consumption_enabled")})
            }
        };
        let mut params = BTreeMap::from([
            ("variables".into(), variables),
            ("features".into(), Value::Object(features)),
        ]);
        let toggles = match op {
            "HomeTimeline" | "HomeLatestTimeline" => json!({"withPayments":false}),
            "UserByScreenName" => {
                json!({"withPayments":false,"withAuxiliaryUserLabels":enabled("blue_business_multi_affiliates_ui_enabled")})
            }
            "UserTweets" | "UserTweetsAndReplies" | "UserMedia" => {
                json!({"withPayments":false,"withArticlePlainText":false})
            }
            "TweetDetail" => json!({"withAuxiliaryUserLabels":false}),
            _ => json!({}),
        };
        let supported: Vec<String> =
            serde_json::from_str(&c[4]).map_err(|_| "Invalid X field metadata.")?;
        let toggles: serde_json::Map<String, Value> = toggles
            .as_object()
            .unwrap()
            .iter()
            .filter(|(name, _)| supported.contains(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        if !toggles.is_empty() {
            params.insert("fieldToggles".into(), Value::Object(toggles));
        }
        out.insert(
            op.into(),
            Captured {
                method: "GET".into(),
                path: format!("/i/api/graphql/{}/{op}", &c[1]),
                params,
                headers: headers.clone(),
            },
        );
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "fetches public X assets only; no account access"]
    fn public_bootstrap() {
        let session = crate::api::Session::parse("auth_token=fixture; ct0=fixture").unwrap();
        let client = crate::api::Client::new(session).unwrap();
        for op in [
            "HomeTimeline",
            "HomeLatestTimeline",
            "SearchTimeline",
            "Bookmarks",
            "UserByScreenName",
            "UserTweets",
            "UserTweetsAndReplies",
            "UserMedia",
            "TweetDetail",
        ] {
            assert!(client.status.contains(op), "Missing {op}");
        }
        println!("{}", client.status);
    }
    #[test]
    fn discovers_thread_contract_without_fixed_query_id() {
        let script = r#"queryId:"fixture-detail",operationName:"TweetDetail",operationType:"query",metadata:{featureSwitches:["flag"],fieldToggles:["withAuxiliaryUserLabels"]}"#;
        let mut out = BTreeMap::new();
        parse_contracts(
            script,
            &json!({"flag":{"value":true}}),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut out,
        )
        .unwrap();
        let detail = &out["TweetDetail"];
        assert_eq!(detail.method, "GET");
        assert_eq!(detail.path, "/i/api/graphql/fixture-detail/TweetDetail");
        assert_eq!(detail.params["variables"]["focalTweetId"], "");
        assert_eq!(detail.params["variables"]["with_rux_injections"], false);
        assert_eq!(detail.params["variables"]["withV2Timeline"], true);
        assert_eq!(detail.params["features"]["flag"], true);
        assert_eq!(
            detail.params["fieldToggles"]["withAuxiliaryUserLabels"],
            false
        );
    }

    #[test]
    fn profile_contracts_discover_ids_features_and_only_supported_toggles() {
        // Metadata names verified in TwitterInternalAPIDocument/docs/json/GraphQL.json (GitHub only).
        for op in ["UserTweetsAndReplies", "UserMedia"] {
            let script = format!(
                r#"queryId:"fixture-{op}",operationName:"{op}",operationType:"query",metadata:{{featureSwitches:["enabled","missing"],fieldToggles:["withArticlePlainText"]}}"#
            );
            let mut out = BTreeMap::new();
            parse_contracts(
                &script,
                &json!({"enabled":{"value":true}}),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut out,
            )
            .unwrap();
            let request = &out[op];
            assert_eq!(request.path, format!("/i/api/graphql/fixture-{op}/{op}"));
            assert_eq!(request.method, "GET");
            assert_eq!(
                request.params["variables"],
                json!({"userId":"","count":40,"includePromotedContent":true,
                "withQuickPromoteEligibilityTweetFields":true,"withVoice":true,"withV2Timeline":true})
            );
            assert_eq!(
                request.params["features"],
                json!({"enabled":true,"missing":false})
            );
            assert_eq!(
                request.params["fieldToggles"],
                json!({"withArticlePlainText":false})
            );
            let mut captured = out.clone();
            captured
                .get_mut(op)
                .unwrap()
                .params
                .insert("variables".into(), json!({"captured":true}));
            parse_contracts(&script, &json!({}), &BTreeMap::new(), &captured, &mut out).unwrap();
            assert_eq!(out[op].params["variables"], json!({"captured":true}));
        }
    }

    #[test]
    fn discovers_legacy_and_uses_x_boolean_semantics() {
        let a = assets(r#"1:"ondemand.s",1:"1234567",2:"bundle.X",2:"0123456789abcdef""#);
        assert_eq!(a["ondemand.s"], format!("{BASE}ondemand.s.1234567a.js"));
        let script = r#"queryId:"abc",operationName:"Bookmarks",operationType:"query",metadata:{featureSwitches:["flag"],fieldToggles:[]}"#;
        let mut out = BTreeMap::new();
        parse_contracts(
            script,
            &json!({}),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut out,
        )
        .unwrap();
        assert_eq!(out["Bookmarks"].params["features"]["flag"], false);
        assert_eq!(out["Bookmarks"].method, "GET");
        for (value, expected) in [
            (json!(true), true),
            (json!("true"), false),
            (json!(false), false),
        ] {
            parse_contracts(
                script,
                &json!({"flag":{"value":value}}),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut out,
            )
            .unwrap();
            assert_eq!(out["Bookmarks"].params["features"]["flag"], expected);
        }

        let home = r#"queryId:"home",operationName:"HomeTimeline",operationType:"query",metadata:{featureSwitches:[],fieldToggles:[]}"#;
        parse_contracts(
            home,
            &json!({}),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut out,
        )
        .unwrap();
        assert_eq!(out["HomeTimeline"].method, "GET");
        assert_eq!(out["HomeTimeline"].path, "/i/api/graphql/home/HomeTimeline");
    }
}
