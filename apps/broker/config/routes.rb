Rails.application.routes.draw do
  post "/v1/sandboxes", to: "sandboxes#create"
  get "/v1/sandboxes/:id", to: "sandboxes#show", constraints: {id: /[a-f0-9]{32}/}, format: false
end
