Rails.application.routes.draw do
  post "/v1/sandboxes", to: "sandboxes#create"
  post "/v1/sandboxes/:id/:operation", to: "sandboxes#lifecycle",
    constraints: {id: /[a-f0-9]{32}/, operation: /suspend|archive/}, format: false
  get "/v1/sandboxes/:id", to: "sandboxes#show", constraints: {id: /[a-f0-9]{32}/}, format: false
end
