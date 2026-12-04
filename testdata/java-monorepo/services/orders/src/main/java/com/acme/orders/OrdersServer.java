package com.acme.orders;

import com.acme.platform.Money;
import java.util.List;

public class OrdersServer {
    public static void main(String[] args) {
        var total = new OrderService().total(List.of(new Money(250, "EUR"), new Money(100, "EUR")));
        System.out.println("total: " + total);
    }
}
