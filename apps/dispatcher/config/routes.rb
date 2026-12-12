Rails.application.routes.draw do
  scope "/v1", format: false do
    resources :sandboxes, only: %i[create show index], constraints: {id: /[0-9a-f]{32}/}
  end
end
