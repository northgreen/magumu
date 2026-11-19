use next_agent::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn provider_rejections_keep_status_and_bounded_actionable_details() {
    tokio::task::LocalSet::new().run_until(async{
    for(status,body,expected) in [
        (400,r#"{"error":{"message":"Supported model: deepseek-flash; invalid model supplied"}}"#.to_owned(),"Supported model"),
        (401,r#"{"message":"Invalid API key"}"#.to_owned(),"Invalid API key"),
        (502,"upstream unavailable".into(),"upstream unavailable"),
        (429,String::new(),"服务端未提供错误详情"),
        (500,"x".repeat(20000),"xxx"),
    ]{
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let address=listener.local_addr().unwrap();
        let server=tokio::task::spawn_local(async move{
            let(mut socket,_)=listener.accept().await.unwrap();let mut request=[0;8192];assert!(socket.read(&mut request).await.unwrap()>0);
            let header=format!("HTTP/1.1 {status} Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len());socket.write_all(header.as_bytes()).await.unwrap();let _=socket.write_all(body.as_bytes()).await;
        });
        let model=HttpModel::new(&HttpModelSettings{name:"local".into(),model:"wrong-name".into(),endpoint:format!("http://{address}/v1/chat/completions"),api_key_env:None,timeouts:Default::default()}).unwrap();
        let(tx,_)=tokio::sync::mpsc::channel(4);
        let error=model.generate(ModelRequest { messages:vec![Message::text("user","hello")],tools:vec![], output_limit: Some(32) },tx,CancellationToken::new()).await.unwrap_err();
        assert!(matches!(&error,Error::ModelHttp{status:code,message,..} if *code==status&&message.contains(expected)&&message.chars().count()<=2048));
        assert!(error.to_string().contains(&format!("HTTP {status}")));server.await.unwrap();
    }
}).await;
}
