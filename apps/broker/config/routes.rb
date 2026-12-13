Rails.application.routes.draw do
  scope "/v1", format: false do
    resources :harnesses, only: %i[create show], constraints: {id: /[a-f0-9]{32}/} do
      post :suspend, on: :member
    end
  end
  post "/v1/sandboxes", to: "sandboxes#create"
  post "/v1/sandboxes/:id/:operation", to: "sandboxes#lifecycle",
    constraints: {id: /[a-f0-9]{32}/, operation: /suspend|archive/}, format: false
  get "/v1/sandboxes/:id", to: "sandboxes#show", constraints: {id: /[a-f0-9]{32}/}, format: false
end
