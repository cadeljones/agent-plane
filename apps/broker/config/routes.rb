Rails.application.routes.draw do
  post "/v1/sandboxes", to: "sandboxes#create"
end
