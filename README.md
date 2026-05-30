##### Deploy to the cloud

###### from spin.toml
`[variables]` 
`telegram_token = { default = "" }
telegram_secret = { default = "" }
fermyon_cloud = { default = "" }
openrouter_api_endpoint = { default = "" }
openrouter_key = { default = "" }
conf = {default = ""}`

###### from CLI
`spin cloud deploy --variable telegram_token = telegram_secret = fermyon_cloud = openrouter_api_endpoint = openrouter_key =`
