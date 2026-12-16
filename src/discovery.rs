//! Read-only agent directory queries. Each request owns its results and
//! checks current permissions independently of any running subscriptions.
use crate::{
    access::Account,
    message::Id,
    relay::{Error, Result},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Guilds,
    Channels,
    Threads,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    op: Kind,
    guild: Option<Id>,
    channel: Option<Id>,
    after: Option<Id>,
    limit: Option<u8>,
}

impl Query {
    pub(crate) fn parse(input: Value) -> Result<Self> {
        let query: Self = serde_json::from_value(input)?;
        let valid_scope = match query.op {
            Kind::Guilds => query.guild.is_none() && query.channel.is_none(),
            Kind::Channels => query.guild.is_some() && query.channel.is_none(),
            Kind::Threads => query.guild.is_some(),
        };
        if !valid_scope || query.limit.is_some_and(|n| !(1..=100).contains(&n)) {
            return Err(Error::Invalid);
        }
        Ok(query)
    }

    pub(crate) fn fetch(&self, account: &Account) -> Result<Value> {
        match self.op {
            Kind::Guilds => {
                let (guilds, partial) = account.shared_guilds()?;
                Ok(self.page(
                    "guilds",
                    guilds,
                    partial,
                    |g| g.0,
                    |(id, name)| json!({"id":id,"name":name}),
                ))
            }
            Kind::Channels => {
                let channels = account.channels(self.guild.ok_or(Error::Invalid)?)?;
                Ok(self.page(
                    "channels",
                    channels,
                    false,
                    |c| c.id,
                    |c| json!({"id":c.id,"name":c.name,"kind":c.kind,"history":c.history}),
                ))
            }
            Kind::Threads => {
                let guild = self.guild.ok_or(Error::Invalid)?;
                let mut parents = account.channels(guild)?;
                if let Some(channel) = self.channel {
                    parents.retain(|c| c.id == channel);
                    if parents.is_empty() {
                        return Err(Error::Denied);
                    }
                }
                let (threads, partial) = account.active_threads(guild, &parents)?;
                Ok(self.page(
                    "threads",
                    threads,
                    partial,
                    |t| t.id,
                    |t| json!({"id":t.id,"name":t.name,"parent_id":t.parent_id}),
                ))
            }
        }
    }

    // Discord can reorder channels between calls. Page only visible IDs in
    // numeric order, and project metadata only for the requested page.
    fn page<T>(
        &self,
        key: &str,
        mut entries: Vec<T>,
        partial: bool,
        id: impl Fn(&T) -> Id,
        project: impl Fn(&T) -> Value,
    ) -> Value {
        if let Some(after) = self.after {
            entries.retain(|item| id(item) > after);
        }
        entries.sort_unstable_by_key(&id);
        let limit = usize::from(self.limit.unwrap_or(25));
        let next = (entries.len() > limit).then(|| id(&entries[limit - 1]));
        let rows: Vec<_> = entries.iter().take(limit).map(project).collect();
        json!({(key):rows,"next_after":next,"partial":partial})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access;

    #[test]
    fn only_shared_guilds_supply_names_and_numeric_cursors() {
        let mut account = Account::synthetic();
        account.fixture = Some(|who, path| {
            assert_eq!(path, "users/@me/guilds?limit=200");
            Ok(if who.to_string() == "2" {
                json!([{"id":"10","name":"Second","owner":true},{"id":"4","name":"User only"},
                       {"id":"9","name":"First","permissions":"8"}])
            } else {
                json!([{"id":"3","name":"Bot only"},{"id":"9"},{"id":"10"}])
            })
        });
        let mut args = json!({"op":"guilds","limit":1});
        let first = Query::parse(args.clone()).unwrap().fetch(&account).unwrap();
        assert_eq!(
            first,
            json!({"guilds":[{"id":"9","name":"First"}],"next_after":"9","partial":false})
        );
        args["after"] = first["next_after"].clone();
        let last = Query::parse(args).unwrap().fetch(&account).unwrap();
        assert_eq!(
            last,
            json!({"guilds":[{"id":"10","name":"Second"}],"next_after":null,"partial":false})
        );
    }

    fn channel_data(who: Id, path: &str) -> access::Result<Value> {
        Ok(match (who.to_string().as_str(), path) {
            ("1", "guilds/3") => {
                json!({"id":"3","owner_id":"4","roles":[{"id":"3","permissions":"66560"}]})
            }
            ("2", "users/@me/guilds/3/member") | ("1", "guilds/3/members/1") => json!({"roles":[]}),
            ("1", "guilds/3/channels") => json!([
                {"id":"20","name":"News","type":5,"permission_overwrites":[]},
                {"id":"9","name":"Help","type":15,"permission_overwrites":[{"type":1,"id":"2","deny":"65536","allow":"0"}]},
                {"id":"7","name":"User only","type":0,"permission_overwrites":[{"type":1,"id":"1","deny":"1024","allow":"0"}]},
                {"id":"6","name":"Bot only","type":0,"permission_overwrites":[{"type":1,"id":"2","deny":"1024","allow":"0"}]},
                {"id":"8","name":"Voice","type":2,"permission_overwrites":[]}
            ]),
            _ => panic!("unexpected directory request by {who}: {path}"),
        })
    }

    #[test]
    fn a_full_server_response_marks_coverage_separately_from_paging() {
        let mut account = Account::synthetic();
        account.fixture = Some(|_, path| {
            assert_eq!(path, "users/@me/guilds?limit=200");
            Ok(Value::Array(
                (1..=200)
                    .rev()
                    .map(|n| json!({"id":n.to_string(),"name":"Server"}))
                    .collect(),
            ))
        });
        let first = Query::parse(json!({"op":"guilds"}))
            .unwrap()
            .fetch(&account)
            .unwrap();
        assert_eq!(first["guilds"].as_array().unwrap().len(), 25);
        assert_eq!(first["next_after"], "25");
        let last = Query::parse(json!({"op":"guilds","after":"100","limit":100}))
            .unwrap()
            .fetch(&account)
            .unwrap();
        assert_eq!(last["guilds"].as_array().unwrap().len(), 100);
        assert!(last["next_after"].is_null());
        assert_eq!(last["partial"], true);
    }

    #[test]
    fn channels_check_both_identities_without_fetching_threads() {
        let mut account = Account::synthetic();
        account.fixture = Some(channel_data);
        let query = Query::parse(json!({"op":"channels","guild":"3"})).unwrap();
        assert_eq!(
            query.fetch(&account).unwrap(),
            json!({
                "channels":[{"id":"9","name":"Help","kind":15,"history":false},
                            {"id":"20","name":"News","kind":5,"history":true}],
                "partial":false,"next_after":null
            })
        );
        let hidden = Query::parse(json!({"op":"threads","guild":"3","channel":"6"})).unwrap();
        assert!(matches!(hidden.fetch(&account), Err(Error::Denied)));
        account.fixture = Some(|_, _| Err(access::Error::Access));
        assert!(matches!(
            query.fetch(&account),
            Err(Error::Access(access::Error::Access))
        ));
    }

    #[test]
    fn agent_browsing_keeps_the_panel_picker_and_subscription_state_separate() {
        use crate::{
            control::{Caller, McpSession, invoke},
            runtime::Runtime,
        };
        let mut account = Account::synthetic();
        account.fixture = Some(|who, path| {
            if path == "guilds/3/threads/active" {
                return Ok(
                    json!({"threads":[{"id":"30","type":11,"guild_id":"3","parent_id":"9","name":"Help post"}]}),
                );
            }
            channel_data(who, path)
        });
        let mut runtime = Some(Runtime::open(account, true).unwrap());
        let input = json!({"op":"channels","guild":"3"});
        let local = invoke(&mut runtime, &Caller::Local, input.clone());
        assert_eq!(local["threads"][0]["id"], "30");
        let packet = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"guild_relay","_meta":{"threadId":"analysis"},"arguments":input}});
        let caller = Caller::Agent(Some("analysis".into()));
        let reply = McpSession::default()
            .rpc(&mut runtime, &caller, packet)
            .unwrap();
        let result = &reply["result"]["structuredContent"];
        assert!(result.get("threads").is_none());
        if std::env::var("GUILD_RELAY_DISCOVERY").as_deref() == Ok("1") {
            assert_eq!(result["channels"][0]["id"], "9");
            assert_eq!(result["status"], "ok");
        } else {
            assert_eq!(result["reason"], "discovery_disabled");
        }
        let status = invoke(&mut runtime, &caller, json!({"op":"status"}));
        assert_eq!(status["subscriptions"], json!([]));
        assert_eq!(status["connection"], "configured");
        assert!(runtime.unwrap().topics.is_empty());
    }

    #[test]
    fn threads_exclude_private_foreign_and_hidden_sources_and_member_data() {
        let mut account = Account::synthetic();
        account.fixture = Some(|who, path| {
            if path != "guilds/3/threads/active" {
                return channel_data(who, path);
            }
            assert_eq!(who.to_string(), "1");
            Ok(json!({"members":[{"user_id":"42"}],"threads":[
                {"id":"30","type":11,"guild_id":"3","parent_id":"9","name":"Help post","owner_id":"42","applied_tags":["21"]},
                {"id":"31","type":12,"guild_id":"3","parent_id":"9","name":"Private"},
                {"id":"32","type":11,"guild_id":"4","parent_id":"9","name":"Other server"},
                {"id":"33","type":11,"guild_id":"3","parent_id":"6","name":"Hidden"},
                {"id":"34","type":10,"guild_id":"3","parent_id":"20","name":"Announcement"},
                {"id":"35","type":11}
            ]}))
        });
        let threads = Query::parse(json!({"op":"threads","guild":"3"})).unwrap();
        let result = threads.fetch(&account).unwrap();
        assert_eq!(
            result["threads"][1],
            json!({"id":"34","parent_id":"20","name":"Announcement"})
        );
        assert_eq!(result["threads"].as_array().unwrap().len(), 2);
        let posts = Query::parse(json!({"op":"threads","guild":"3","channel":"9"})).unwrap();
        assert_eq!(
            posts.fetch(&account).unwrap(),
            json!({
                "threads":[{"id":"30","parent_id":"9","name":"Help post"}],"partial":true,"next_after":null
            })
        );
    }
}
